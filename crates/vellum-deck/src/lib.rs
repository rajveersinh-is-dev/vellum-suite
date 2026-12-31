//! Vellum Deck presentation engine: slides, layouts, themes, shapes, text boxes,
//! embedded tables & charts, alignment, distribution, z-order layers, grouping,
//! transitions, speaker notes, SVG export, handout PDF, and PPTX/ODP/PDF conversion.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write as _;
use vellum_core::{ChartKind, ChartSpec, ColorRgba, Result};
use vellum_formats::{
    SlideTextData, export_odp, export_pptx, import_odp, import_pptx, svg_document, xml_escape,
};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage, estimate_text_width};

pub mod layout_anim;
pub use layout_anim::*;

/// Canonical slide canvas width in typographic points / SVG units (16:9).
pub const SLIDE_WIDTH: f32 = 960.0;
/// Canonical slide canvas height in typographic points / SVG units (16:9).
pub const SLIDE_HEIGHT: f32 = 540.0;

pub(crate) const SAFE_MARGIN_X: f32 = 64.0;
pub(crate) const SAFE_RIGHT_X: f32 = SLIDE_WIDTH - SAFE_MARGIN_X;
pub(crate) const SAFE_TOP_Y: f32 = 112.0;
pub(crate) const SAFE_BOTTOM_Y: f32 = 484.0;
pub(crate) const MIN_ELEMENT_W: f32 = 32.0;
pub(crate) const MIN_ELEMENT_H: f32 = 24.0;

const PIE_PALETTE: [ColorRgba; 8] = [
    ColorRgba::rgb(37, 99, 235),
    ColorRgba::rgb(20, 128, 118),
    ColorRgba::rgb(217, 119, 6),
    ColorRgba::rgb(225, 29, 72),
    ColorRgba::rgb(124, 58, 237),
    ColorRgba::rgb(16, 185, 129),
    ColorRgba::rgb(14, 165, 233),
    ColorRgba::rgb(71, 85, 105),
];

/// Computes WCAG 2.1 relative luminance in `[0.0, 1.0]` for an sRGB color.
pub fn relative_luminance(color: ColorRgba) -> f32 {
    fn channel(v: u8) -> f32 {
        let c = v as f32 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
}

/// Returns crisp dark or light ink with strong contrast against `bg`.
pub fn auto_ink_for_bg(bg: ColorRgba) -> ColorRgba {
    if relative_luminance(bg) < 0.45 {
        ColorRgba::rgb(248, 250, 252)
    } else {
        ColorRgba::rgb(15, 23, 42)
    }
}

/// Returns `preferred` if it meets a contrast ratio of at least `3.5:1` against
/// `bg`, otherwise falls back to [`auto_ink_for_bg`].
pub fn contrasting_text_color(bg: ColorRgba, preferred: ColorRgba) -> ColorRgba {
    let l1 = relative_luminance(bg);
    let l2 = relative_luminance(preferred);
    let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
    let ratio = (hi + 0.05) / (lo + 0.05);
    if ratio >= 3.5 {
        preferred
    } else {
        auto_ink_for_bg(bg)
    }
}

/// Shared non-overlapping layout rectangle in canonical `960x540` slide space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlideRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Computed layout zones for bullets, embedded table, and embedded chart so
/// SVG export, PDF export, handout PDF, editor canvas, and presenter mode agree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContentZones {
    pub bullets_x: f32,
    pub bullets_y: f32,
    pub bullets_w: f32,
    pub bullets_max_y: f32,
    pub table_rect: Option<SlideRect>,
    pub chart_rect: Option<SlideRect>,
}

/// Computes non-overlapping layout zones for a slide's body content.
pub fn content_zones(slide: &Slide) -> ContentZones {
    let has_bullets = !slide.bullets.is_empty() && !matches!(slide.layout, SlideLayout::Blank);
    let has_table = slide.table.as_ref().is_some_and(|t| !t.is_empty());
    let has_chart = slide.chart.is_some();

    let base_y = match slide.layout {
        SlideLayout::Title => 300.0,
        SlideLayout::SectionHeader => 312.0,
        SlideLayout::Blank => 48.0,
        SlideLayout::TitleAndContent | SlideLayout::TwoColumn => {
            if slide.subtitle.trim().is_empty() {
                122.0
            } else {
                150.0
            }
        }
    };
    let bottom = SAFE_BOTTOM_Y;
    let avail_h = (bottom - base_y).max(120.0);

    match (has_table, has_chart) {
        (true, true) => {
            if has_bullets {
                let top_h = (avail_h * 0.34).clamp(72.0, 128.0);
                let media_y = base_y + top_h + 14.0;
                let media_h = (bottom - media_y).max(120.0);
                ContentZones {
                    bullets_x: SAFE_MARGIN_X,
                    bullets_y: base_y,
                    bullets_w: SAFE_RIGHT_X - SAFE_MARGIN_X,
                    bullets_max_y: base_y + top_h,
                    table_rect: Some(SlideRect {
                        x: SAFE_MARGIN_X,
                        y: media_y,
                        w: 404.0,
                        h: media_h,
                    }),
                    chart_rect: Some(SlideRect {
                        x: 492.0,
                        y: media_y,
                        w: 404.0,
                        h: media_h,
                    }),
                }
            } else {
                ContentZones {
                    bullets_x: SAFE_MARGIN_X,
                    bullets_y: base_y,
                    bullets_w: 0.0,
                    bullets_max_y: base_y,
                    table_rect: Some(SlideRect {
                        x: SAFE_MARGIN_X,
                        y: base_y,
                        w: 404.0,
                        h: avail_h.min(340.0),
                    }),
                    chart_rect: Some(SlideRect {
                        x: 492.0,
                        y: base_y,
                        w: 404.0,
                        h: avail_h.min(340.0),
                    }),
                }
            }
        }
        (false, true) => {
            if has_bullets {
                ContentZones {
                    bullets_x: SAFE_MARGIN_X,
                    bullets_y: base_y,
                    bullets_w: 392.0,
                    bullets_max_y: bottom,
                    table_rect: None,
                    chart_rect: Some(SlideRect {
                        x: 484.0,
                        y: base_y,
                        w: 412.0,
                        h: avail_h.min(310.0),
                    }),
                }
            } else {
                ContentZones {
                    bullets_x: SAFE_MARGIN_X,
                    bullets_y: base_y,
                    bullets_w: 0.0,
                    bullets_max_y: base_y,
                    table_rect: None,
                    chart_rect: Some(SlideRect {
                        x: SAFE_MARGIN_X,
                        y: base_y,
                        w: SAFE_RIGHT_X - SAFE_MARGIN_X,
                        h: avail_h.min(340.0),
                    }),
                }
            }
        }
        (true, false) => {
            if has_bullets {
                ContentZones {
                    bullets_x: SAFE_MARGIN_X,
                    bullets_y: base_y,
                    bullets_w: 392.0,
                    bullets_max_y: bottom,
                    table_rect: Some(SlideRect {
                        x: 484.0,
                        y: base_y,
                        w: 412.0,
                        h: avail_h.min(310.0),
                    }),
                    chart_rect: None,
                }
            } else {
                ContentZones {
                    bullets_x: SAFE_MARGIN_X,
                    bullets_y: base_y,
                    bullets_w: 0.0,
                    bullets_max_y: base_y,
                    table_rect: Some(SlideRect {
                        x: SAFE_MARGIN_X,
                        y: base_y,
                        w: SAFE_RIGHT_X - SAFE_MARGIN_X,
                        h: avail_h.min(340.0),
                    }),
                    chart_rect: None,
                }
            }
        }
        (false, false) => ContentZones {
            bullets_x: SAFE_MARGIN_X,
            bullets_y: base_y,
            bullets_w: SAFE_RIGHT_X - SAFE_MARGIN_X,
            bullets_max_y: bottom,
            table_rect: None,
            chart_rect: None,
        },
    }
}

/// Computes polygon vertices for a right-pointing block arrow inside `(x, y, w, h)`.
pub fn arrow_polygon(x: f32, y: f32, w: f32, h: f32) -> [(f32, f32); 7] {
    let head_w = (w * 0.35).clamp(10.0, w * 0.65);
    let shaft_x = x + w - head_w;
    let top_shaft = y + h * 0.25;
    let bot_shaft = y + h * 0.75;
    let mid_y = y + h * 0.5;
    [
        (x, top_shaft),
        (shaft_x, top_shaft),
        (shaft_x, y),
        (x + w, mid_y),
        (shaft_x, y + h),
        (shaft_x, bot_shaft),
        (x, bot_shaft),
    ]
}

/// Computes polygon vertices for a speech-bubble callout inside `(x, y, w, h)`.
pub fn callout_polygon(x: f32, y: f32, w: f32, h: f32) -> [(f32, f32); 7] {
    let tail_h = (h * 0.24).clamp(6.0, 22.0);
    let body_bottom = y + h - tail_h;
    let tx0 = x + (w * 0.16).min(30.0);
    let tx_tip = x + (w * 0.12).min(20.0);
    let tx1 = x + (w * 0.32).min(56.0);
    [
        (x, y),
        (x + w, y),
        (x + w, body_bottom),
        (tx1, body_bottom),
        (tx_tip, y + h),
        (tx0, body_bottom),
        (x, body_bottom),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlideLayout {
    Title,
    TitleAndContent,
    TwoColumn,
    SectionHeader,
    Blank,
}

impl SlideLayout {
    pub const ALL: [Self; 5] = [
        Self::Title,
        Self::TitleAndContent,
        Self::TwoColumn,
        Self::SectionHeader,
        Self::Blank,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Title => "Title Slide",
            Self::TitleAndContent => "Title & Content",
            Self::TwoColumn => "Two Column",
            Self::SectionHeader => "Section Header",
            Self::Blank => "Blank",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionKind {
    None,
    Fade,
    SlideLeft,
    SlideUp,
    Zoom,
}

impl TransitionKind {
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Fade,
        Self::SlideLeft,
        Self::SlideUp,
        Self::Zoom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Fade => "Fade",
            Self::SlideLeft => "Slide Left",
            Self::SlideUp => "Slide Up",
            Self::Zoom => "Zoom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShapeKind {
    Rectangle,
    RoundedRect,
    Ellipse,
    Arrow,
    Callout,
}

impl ShapeKind {
    pub const ALL: [Self; 5] = [
        Self::Rectangle,
        Self::RoundedRect,
        Self::Ellipse,
        Self::Arrow,
        Self::Callout,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectangle",
            Self::RoundedRect => "Rounded Rect",
            Self::Ellipse => "Ellipse",
            Self::Arrow => "Arrow",
            Self::Callout => "Callout",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlideElement {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text: String,
    pub shape: ShapeKind,
    pub fill: ColorRgba,
    pub stroke: ColorRgba,
    pub text_color: ColorRgba,
    pub font_size: f32,
    #[serde(default)]
    pub group_id: Option<u64>,
}

impl SlideElement {
    pub fn clamp_min_size(&mut self) {
        self.w = self.w.max(MIN_ELEMENT_W);
        self.h = self.h.max(MIN_ELEMENT_H);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckTheme {
    pub name: String,
    pub background: ColorRgba,
    pub title_color: ColorRgba,
    pub body_color: ColorRgba,
    pub accent: ColorRgba,
}

impl Default for DeckTheme {
    fn default() -> Self {
        Self::vellum_light()
    }
}

impl DeckTheme {
    pub fn vellum_light() -> Self {
        Self {
            name: "Vellum Clean".into(),
            background: ColorRgba::WHITE,
            title_color: ColorRgba::rgb(15, 23, 42),
            body_color: ColorRgba::rgb(51, 65, 85),
            accent: ColorRgba::ACCENT_TEAL,
        }
    }

    pub fn midnight() -> Self {
        Self {
            name: "Midnight Slate".into(),
            background: ColorRgba::rgb(15, 23, 42),
            title_color: ColorRgba::WHITE,
            body_color: ColorRgba::rgb(203, 213, 225),
            accent: ColorRgba::rgb(56, 189, 248),
        }
    }

    pub fn amber_studio() -> Self {
        Self {
            name: "Amber Studio".into(),
            background: ColorRgba::rgb(255, 251, 235),
            title_color: ColorRgba::rgb(120, 53, 15),
            body_color: ColorRgba::rgb(68, 64, 60),
            accent: ColorRgba::ACCENT_AMBER,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Slide {
    pub id: u64,
    pub layout: SlideLayout,
    pub title: String,
    pub subtitle: String,
    pub bullets: Vec<String>,
    pub notes: String,
    pub transition: TransitionKind,
    pub background_override: Option<ColorRgba>,
    pub elements: Vec<SlideElement>,
    #[serde(default)]
    pub chart: Option<ChartSpec>,
    #[serde(default)]
    pub table: Option<Vec<Vec<String>>>,
    #[serde(default = "default_transition_duration_ms")]
    pub transition_duration_ms: u32,
    #[serde(default)]
    pub animations: Vec<ElementAnimation>,
    #[serde(default)]
    pub element_rotations: HashMap<u64, f32>,
}

fn resolve_target_indices(len: usize, indices: Option<&[usize]>) -> Vec<usize> {
    let mut out: Vec<usize> = match indices {
        Some(slice) => slice.iter().copied().filter(|&i| i < len).collect(),
        None => (0..len).collect(),
    };
    out.sort_unstable();
    out.dedup();
    out
}

fn format_chart_val(v: f64) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let v = if v.abs() < 1e-9 { 0.0 } else { v };
    if v.abs() >= 1000.0 || (v - v.round()).abs() < 0.05 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars <= 1 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

impl Slide {
    pub fn new(title: impl Into<String>, layout: SlideLayout) -> Self {
        Self {
            id: vellum_core::next_id(),
            layout,
            title: title.into(),
            subtitle: String::new(),
            bullets: Vec::new(),
            notes: String::new(),
            transition: TransitionKind::Fade,
            background_override: None,
            elements: Vec::new(),
            chart: None,
            table: None,
            transition_duration_ms: DEFAULT_TRANSITION_DURATION_MS,
            animations: Vec::new(),
            element_rotations: HashMap::new(),
        }
    }

    /// Aligns elements matching `ids` using [`align_elements`].
    pub fn align_elements_by_id(&mut self, ids: &[u64], mode: AlignMode) -> usize {
        align_elements(&mut self.elements, ids, mode)
    }

    /// Distributes elements matching `ids` using [`distribute_elements`].
    pub fn distribute_elements_by_id(&mut self, ids: &[u64], mode: DistributeMode) -> usize {
        distribute_elements(&mut self.elements, ids, mode)
    }

    /// Returns this slide's transition kind and duration.
    pub fn slide_transition(&self) -> SlideTransition {
        SlideTransition::new(self.transition, self.transition_duration_ms)
    }

    /// Updates this slide's transition kind and duration.
    pub fn set_slide_transition(&mut self, transition: SlideTransition) {
        self.transition = transition.kind;
        self.transition_duration_ms = transition.duration_ms;
    }

    /// Returns a deterministically sorted clone of this slide's animation timeline.
    pub fn sorted_animations(&self) -> Vec<ElementAnimation> {
        let mut out = self.animations.clone();
        sort_animation_timeline(&mut out);
        out
    }

    /// Returns the rotation angle in degrees for `element_id` (default `0.0`).
    pub fn element_rotation(&self, element_id: u64) -> f32 {
        self.element_rotations
            .get(&element_id)
            .copied()
            .unwrap_or(0.0_f32)
    }

    /// Sets the rotation angle in degrees for `element_id`, removing near-zero entries.
    pub fn set_element_rotation(&mut self, element_id: u64, deg: f32) {
        let norm = normalize_rotation_deg(deg);
        if norm.abs() < 1e-4_f32 {
            self.element_rotations.remove(&element_id);
        } else {
            self.element_rotations.insert(element_id, norm);
        }
    }

    pub fn bring_to_front(&mut self, idx: usize) {
        let _ = self.bring_to_front_returning(idx);
    }

    pub fn bring_to_front_returning(&mut self, idx: usize) -> Option<usize> {
        if idx < self.elements.len() {
            let el = self.elements.remove(idx);
            self.elements.push(el);
            Some(self.elements.len() - 1)
        } else {
            None
        }
    }

    pub fn send_to_back(&mut self, idx: usize) {
        let _ = self.send_to_back_returning(idx);
    }

    pub fn send_to_back_returning(&mut self, idx: usize) -> Option<usize> {
        if idx < self.elements.len() {
            let el = self.elements.remove(idx);
            self.elements.insert(0, el);
            Some(0)
        } else {
            None
        }
    }

    pub fn bring_forward(&mut self, idx: usize) -> Option<usize> {
        if idx >= self.elements.len() {
            return None;
        }
        if idx + 1 < self.elements.len() {
            self.elements.swap(idx, idx + 1);
            Some(idx + 1)
        } else {
            Some(idx)
        }
    }

    pub fn send_backward(&mut self, idx: usize) -> Option<usize> {
        if idx >= self.elements.len() {
            return None;
        }
        if idx > 0 {
            self.elements.swap(idx, idx - 1);
            Some(idx - 1)
        } else {
            Some(0)
        }
    }

    pub fn align_elements_left(&mut self, x: f32) {
        for el in &mut self.elements {
            el.x = x;
        }
    }

    /// Distributes all elements horizontally between `start_x` and `end_x`
    /// with equal gaps, respecting each element's actual width `el.w`.
    pub fn distribute_horizontally(&mut self, start_x: f32, end_x: f32) {
        let n = self.elements.len();
        if n < 2 {
            return;
        }
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| {
            self.elements[a]
                .x
                .total_cmp(&self.elements[b].x)
                .then_with(|| a.cmp(&b))
        });
        let total_w: f32 = order.iter().map(|&i| self.elements[i].w).sum();
        let gap = (end_x - start_x - total_w) / (n - 1) as f32;
        let mut cursor = start_x;
        for i in order {
            self.elements[i].x = cursor;
            cursor += self.elements[i].w + gap;
        }
    }

    pub fn align_selected_left(&mut self, indices: Option<&[usize]>) {
        let target = resolve_target_indices(self.elements.len(), indices);
        if target.is_empty() {
            return;
        }
        let left = if target.len() == 1 {
            SAFE_MARGIN_X
        } else {
            target
                .iter()
                .map(|&i| self.elements[i].x)
                .fold(f32::INFINITY, f32::min)
        };
        for i in target {
            self.elements[i].x = left;
        }
    }

    pub fn align_selected_center(&mut self, indices: Option<&[usize]>) {
        let target = resolve_target_indices(self.elements.len(), indices);
        if target.is_empty() {
            return;
        }
        let center_x = if target.len() == 1 {
            SLIDE_WIDTH * 0.5
        } else {
            let min_x = target
                .iter()
                .map(|&i| self.elements[i].x)
                .fold(f32::INFINITY, f32::min);
            let max_x = target
                .iter()
                .map(|&i| self.elements[i].x + self.elements[i].w)
                .fold(f32::NEG_INFINITY, f32::max);
            (min_x + max_x) * 0.5
        };
        for i in target {
            self.elements[i].x = center_x - self.elements[i].w * 0.5;
        }
    }

    pub fn align_selected_right(&mut self, indices: Option<&[usize]>) {
        let target = resolve_target_indices(self.elements.len(), indices);
        if target.is_empty() {
            return;
        }
        let right = if target.len() == 1 {
            SAFE_RIGHT_X
        } else {
            target
                .iter()
                .map(|&i| self.elements[i].x + self.elements[i].w)
                .fold(f32::NEG_INFINITY, f32::max)
        };
        for i in target {
            self.elements[i].x = right - self.elements[i].w;
        }
    }

    pub fn align_selected_top(&mut self, indices: Option<&[usize]>) {
        let target = resolve_target_indices(self.elements.len(), indices);
        if target.is_empty() {
            return;
        }
        let top = if target.len() == 1 {
            SAFE_TOP_Y
        } else {
            target
                .iter()
                .map(|&i| self.elements[i].y)
                .fold(f32::INFINITY, f32::min)
        };
        for i in target {
            self.elements[i].y = top;
        }
    }

    pub fn align_selected_middle(&mut self, indices: Option<&[usize]>) {
        let target = resolve_target_indices(self.elements.len(), indices);
        if target.is_empty() {
            return;
        }
        let mid_y = if target.len() == 1 {
            SLIDE_HEIGHT * 0.5
        } else {
            let min_y = target
                .iter()
                .map(|&i| self.elements[i].y)
                .fold(f32::INFINITY, f32::min);
            let max_y = target
                .iter()
                .map(|&i| self.elements[i].y + self.elements[i].h)
                .fold(f32::NEG_INFINITY, f32::max);
            (min_y + max_y) * 0.5
        };
        for i in target {
            self.elements[i].y = mid_y - self.elements[i].h * 0.5;
        }
    }

    pub fn align_selected_bottom(&mut self, indices: Option<&[usize]>) {
        let target = resolve_target_indices(self.elements.len(), indices);
        if target.is_empty() {
            return;
        }
        let bottom = if target.len() == 1 {
            SAFE_BOTTOM_Y
        } else {
            target
                .iter()
                .map(|&i| self.elements[i].y + self.elements[i].h)
                .fold(f32::NEG_INFINITY, f32::max)
        };
        for i in target {
            self.elements[i].y = bottom - self.elements[i].h;
        }
    }

    /// Distributes selected (or all) elements horizontally with equal gaps
    /// between shapes, preserving outer bounds and respecting each `el.w`.
    pub fn distribute_selected_horizontally(&mut self, indices: Option<&[usize]>) {
        let mut target = resolve_target_indices(self.elements.len(), indices);
        if target.len() < 3 {
            return;
        }
        target.sort_by(|&a, &b| {
            self.elements[a]
                .x
                .total_cmp(&self.elements[b].x)
                .then_with(|| a.cmp(&b))
        });
        let start_x = self.elements[target[0]].x;
        let end_x = target
            .iter()
            .map(|&i| self.elements[i].x + self.elements[i].w)
            .fold(f32::NEG_INFINITY, f32::max);
        let total_w: f32 = target.iter().map(|&i| self.elements[i].w).sum();
        let gap = (end_x - start_x - total_w) / (target.len() - 1) as f32;
        let mut cursor = start_x;
        for i in target {
            self.elements[i].x = cursor;
            cursor += self.elements[i].w + gap;
        }
    }

    /// Distributes selected (or all) elements vertically with equal gaps
    /// between shapes, preserving outer bounds and respecting each `el.h`.
    pub fn distribute_selected_vertically(&mut self, indices: Option<&[usize]>) {
        let mut target = resolve_target_indices(self.elements.len(), indices);
        if target.len() < 3 {
            return;
        }
        target.sort_by(|&a, &b| {
            self.elements[a]
                .y
                .total_cmp(&self.elements[b].y)
                .then_with(|| a.cmp(&b))
        });
        let start_y = self.elements[target[0]].y;
        let end_y = target
            .iter()
            .map(|&i| self.elements[i].y + self.elements[i].h)
            .fold(f32::NEG_INFINITY, f32::max);
        let total_h: f32 = target.iter().map(|&i| self.elements[i].h).sum();
        let gap = (end_y - start_y - total_h) / (target.len() - 1) as f32;
        let mut cursor = start_y;
        for i in target {
            self.elements[i].y = cursor;
            cursor += self.elements[i].h + gap;
        }
    }

    /// Groups 2 or more valid unique elements under a fresh `group_id`.
    pub fn group_elements(&mut self, indices: &[usize]) -> Option<u64> {
        let target = resolve_target_indices(self.elements.len(), Some(indices));
        if target.len() < 2 {
            return None;
        }
        let gid = vellum_core::next_id();
        for i in target {
            self.elements[i].group_id = Some(gid);
        }
        Some(gid)
    }

    /// Clears `group_id` on all specified elements and any sibling members
    /// sharing those group IDs. Returns the number of elements ungrouped.
    pub fn ungroup_elements(&mut self, indices: &[usize]) -> usize {
        let target = resolve_target_indices(self.elements.len(), Some(indices));
        let gids: Vec<u64> = target
            .iter()
            .filter_map(|&i| self.elements[i].group_id)
            .collect();
        if gids.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        for el in &mut self.elements {
            if let Some(g) = el.group_id
                && gids.contains(&g)
            {
                el.group_id = None;
                count += 1;
            }
        }
        count
    }

    /// Returns indices of all elements belonging to `group_id`.
    pub fn group_members(&self, group_id: u64) -> Vec<usize> {
        self.elements
            .iter()
            .enumerate()
            .filter_map(|(i, el)| (el.group_id == Some(group_id)).then_some(i))
            .collect()
    }

    pub fn to_svg(&self, theme: &DeckTheme) -> String {
        let bg = self.background_override.unwrap_or(theme.background);
        let title_col = contrasting_text_color(bg, theme.title_color);
        let body_col = contrasting_text_color(bg, theme.body_color);
        let accent_hex = theme.accent.to_hash_hex();
        let bg_hex = bg.to_hash_hex();
        let title_hex = title_col.to_hash_hex();
        let body_hex = body_col.to_hash_hex();

        let mut body = format!(
            "<rect x=\"0\" y=\"0\" width=\"{SLIDE_WIDTH}\" height=\"{SLIDE_HEIGHT}\" fill=\"{bg_hex}\"/>\n\
             <rect x=\"0\" y=\"0\" width=\"{SLIDE_WIDTH}\" height=\"10\" fill=\"{accent_hex}\"/>\n"
        );

        let zones = content_zones(self);

        match self.layout {
            SlideLayout::Title => {
                let _ = writeln!(
                    body,
                    "<rect x=\"72\" y=\"158\" width=\"84\" height=\"6\" rx=\"3\" fill=\"{accent_hex}\"/>"
                );
                let _ = writeln!(
                    body,
                    "<text x=\"72\" y=\"214\" font-family=\"sans-serif\" font-size=\"40\" font-weight=\"bold\" fill=\"{title_hex}\">{}</text>",
                    xml_escape(&self.title)
                );
                if !self.subtitle.trim().is_empty() {
                    let _ = writeln!(
                        body,
                        "<text x=\"72\" y=\"260\" font-family=\"sans-serif\" font-size=\"22\" fill=\"{body_hex}\">{}</text>",
                        xml_escape(&self.subtitle)
                    );
                }
            }
            SlideLayout::SectionHeader => {
                let _ = writeln!(
                    body,
                    "<rect x=\"0\" y=\"10\" width=\"24\" height=\"{}\" fill=\"{accent_hex}\"/>",
                    SLIDE_HEIGHT - 10.0
                );
                let _ = writeln!(
                    body,
                    "<text x=\"72\" y=\"220\" font-family=\"sans-serif\" font-size=\"36\" font-weight=\"bold\" fill=\"{title_hex}\">{}</text>",
                    xml_escape(&self.title)
                );
                let _ = writeln!(
                    body,
                    "<line x1=\"72\" y1=\"240\" x2=\"260\" y2=\"240\" stroke=\"{accent_hex}\" stroke-width=\"3\"/>"
                );
                if !self.subtitle.trim().is_empty() {
                    let _ = writeln!(
                        body,
                        "<text x=\"72\" y=\"280\" font-family=\"sans-serif\" font-size=\"20\" fill=\"{body_hex}\">{}</text>",
                        xml_escape(&self.subtitle)
                    );
                }
            }
            SlideLayout::TitleAndContent | SlideLayout::TwoColumn => {
                let _ = writeln!(
                    body,
                    "<text x=\"64\" y=\"72\" font-family=\"sans-serif\" font-size=\"28\" font-weight=\"bold\" fill=\"{title_hex}\">{}</text>",
                    xml_escape(&self.title)
                );
                let _ = writeln!(
                    body,
                    "<line x1=\"64\" y1=\"92\" x2=\"896\" y2=\"92\" stroke=\"{accent_hex}\" stroke-width=\"2\"/>"
                );
                if !self.subtitle.trim().is_empty() {
                    let _ = writeln!(
                        body,
                        "<text x=\"64\" y=\"120\" font-family=\"sans-serif\" font-size=\"16\" fill=\"{body_hex}\">{}</text>",
                        xml_escape(&self.subtitle)
                    );
                }
            }
            SlideLayout::Blank => {}
        }

        if !self.bullets.is_empty() && zones.bullets_w > 0.0 {
            if self.layout == SlideLayout::TwoColumn
                && zones.table_rect.is_none()
                && zones.chart_rect.is_none()
            {
                let mid = self.bullets.len().div_ceil(2);
                let col_w: f32 = 396.0;
                let _ = writeln!(
                    body,
                    "<line x1=\"480\" y1=\"{}\" x2=\"480\" y2=\"{}\" stroke=\"{accent_hex}\" stroke-opacity=\"0.35\" stroke-width=\"1\"/>",
                    zones.bullets_y,
                    zones.bullets_max_y.min(460.0)
                );
                let mut ly = zones.bullets_y + 18.0;
                for b in &self.bullets[..mid] {
                    if ly > zones.bullets_max_y {
                        break;
                    }
                    let max_chars = ((col_w - 20.0) / 9.2).max(12.0) as usize;
                    let _ = writeln!(
                        body,
                        "<text x=\"72\" y=\"{ly}\" font-family=\"sans-serif\" font-size=\"17\" fill=\"{body_hex}\">• {}</text>",
                        xml_escape(&truncate_chars(b, max_chars))
                    );
                    ly += 28.0;
                }
                let mut ry = zones.bullets_y + 18.0;
                for b in &self.bullets[mid..] {
                    if ry > zones.bullets_max_y {
                        break;
                    }
                    let max_chars = ((col_w - 20.0) / 9.2).max(12.0) as usize;
                    let _ = writeln!(
                        body,
                        "<text x=\"504\" y=\"{ry}\" font-family=\"sans-serif\" font-size=\"17\" fill=\"{body_hex}\">• {}</text>",
                        xml_escape(&truncate_chars(b, max_chars))
                    );
                    ry += 28.0;
                }
            } else {
                let mut y = zones.bullets_y + 18.0;
                let max_chars = ((zones.bullets_w - 24.0) / 9.2).max(14.0) as usize;
                for b in &self.bullets {
                    if y > zones.bullets_max_y {
                        break;
                    }
                    let _ = writeln!(
                        body,
                        "<text x=\"{}\" y=\"{y}\" font-family=\"sans-serif\" font-size=\"17\" fill=\"{body_hex}\">• {}</text>",
                        zones.bullets_x + 12.0,
                        xml_escape(&truncate_chars(b, max_chars))
                    );
                    y += 28.0;
                }
            }
        }

        if let (Some(tbl), Some(rect)) = (&self.table, zones.table_rect) {
            append_svg_table(&mut body, tbl, rect, theme);
        }

        if let (Some(chart), Some(rect)) = (&self.chart, zones.chart_rect) {
            append_svg_chart(&mut body, chart, rect, bg, body_col);
        }

        for el in &self.elements {
            let rot = self.element_rotation(el.id);
            append_svg_element(&mut body, el, rot);
        }

        svg_document(SLIDE_WIDTH, SLIDE_HEIGHT, &body)
    }
}

fn append_svg_element(body: &mut String, el: &SlideElement, rotation_deg: f32) {
    let fill = el.fill.to_hash_hex();
    let stroke = el.stroke.to_hash_hex();
    let text_col = el.text_color.to_hash_hex();
    let transform = svg_rotate_transform(el, rotation_deg);
    if let Some(ref tf) = transform {
        let _ = writeln!(body, "<g transform=\"{tf}\">");
    }

    match el.shape {
        ShapeKind::Rectangle => {
            let _ = writeln!(
                body,
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>",
                el.x, el.y, el.w, el.h
            );
        }
        ShapeKind::RoundedRect => {
            let r = 8.0_f32.min(el.w * 0.5).min(el.h * 0.5);
            let _ = writeln!(
                body,
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"{r:.1}\" ry=\"{r:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>",
                el.x, el.y, el.w, el.h
            );
        }
        ShapeKind::Ellipse => {
            let cx = el.x + el.w * 0.5;
            let cy = el.y + el.h * 0.5;
            let rx = el.w * 0.5;
            let ry = el.h * 0.5;
            let _ = writeln!(
                body,
                "<ellipse cx=\"{cx:.1}\" cy=\"{cy:.1}\" rx=\"{rx:.1}\" ry=\"{ry:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>"
            );
        }
        ShapeKind::Arrow => {
            let pts = arrow_polygon(el.x, el.y, el.w, el.h);
            let pstr = pts
                .iter()
                .map(|(px, py)| format!("{px:.1},{py:.1}"))
                .collect::<Vec<_>>()
                .join(" ");
            let _ = writeln!(
                body,
                "<polygon points=\"{pstr}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>"
            );
        }
        ShapeKind::Callout => {
            let pts = callout_polygon(el.x, el.y, el.w, el.h);
            let d = format!(
                "M {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1} Z",
                pts[0].0,
                pts[0].1,
                pts[1].0,
                pts[1].1,
                pts[2].0,
                pts[2].1,
                pts[3].0,
                pts[3].1,
                pts[4].0,
                pts[4].1,
                pts[5].0,
                pts[5].1,
                pts[6].0,
                pts[6].1
            );
            let _ = writeln!(
                body,
                "<path d=\"{d}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>"
            );
        }
    }

    if !el.text.is_empty() {
        let tx = el.x + el.w * 0.5;
        let ty = match el.shape {
            ShapeKind::Callout => el.y + (el.h - (el.h * 0.24).clamp(6.0, 22.0)) * 0.5,
            _ => el.y + el.h * 0.5,
        };
        let _ = writeln!(
            body,
            "<text x=\"{tx:.1}\" y=\"{ty:.1}\" text-anchor=\"middle\" dominant-baseline=\"central\" font-family=\"sans-serif\" font-size=\"{:.1}\" fill=\"{text_col}\">{}</text>",
            el.font_size,
            xml_escape(&el.text)
        );
    }

    if transform.is_some() {
        let _ = writeln!(body, "</g>");
    }
}

fn append_svg_table(body: &mut String, rows: &[Vec<String>], rect: SlideRect, theme: &DeckTheme) {
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
    let col_w = rect.w / cols as f32;
    let max_rows = rows.len().max(1);
    let row_h = (rect.h / max_rows as f32).clamp(20.0, 32.0);
    let visible_rows = ((rect.h / row_h).floor() as usize).max(1).min(rows.len());
    let header_bg = theme.accent.to_hash_hex();
    let header_ink = auto_ink_for_bg(theme.accent).to_hash_hex();
    let max_chars = ((col_w - 12.0) / 6.8).max(4.0) as usize;

    for (ri, row) in rows.iter().take(visible_rows).enumerate() {
        let ry = rect.y + ri as f32 * row_h;
        for ci in 0..cols {
            let cx = rect.x + ci as f32 * col_w;
            let (fill, text_col, weight) = if ri == 0 {
                (
                    header_bg.as_str(),
                    header_ink.as_str(),
                    " font-weight=\"bold\"",
                )
            } else if ri % 2 == 0 {
                ("#F1F5F9", "#0F172A", "")
            } else {
                ("#FFFFFF", "#0F172A", "")
            };
            let _ = writeln!(
                body,
                "<rect x=\"{cx:.1}\" y=\"{ry:.1}\" width=\"{col_w:.1}\" height=\"{row_h:.1}\" fill=\"{fill}\" stroke=\"#CBD5E1\" stroke-width=\"1\"/>"
            );
            if let Some(cell) = row.get(ci) {
                let _ = writeln!(
                    body,
                    "<text x=\"{:.1}\" y=\"{:.1}\" dominant-baseline=\"central\" font-family=\"sans-serif\" font-size=\"11\"{weight} fill=\"{text_col}\">{}</text>",
                    cx + 6.0,
                    ry + row_h * 0.5,
                    xml_escape(&truncate_chars(cell, max_chars))
                );
            }
        }
    }
}

fn append_svg_chart(
    body: &mut String,
    chart: &ChartSpec,
    rect: SlideRect,
    slide_bg: ColorRgba,
    _body_col: ColorRgba,
) {
    let card_bg = if relative_luminance(slide_bg) < 0.45 {
        "#1E293B"
    } else {
        "#F8FAFC"
    };
    let card_ink = if relative_luminance(slide_bg) < 0.45 {
        "#F8FAFC"
    } else {
        "#0F172A"
    };
    let border_col = if relative_luminance(slide_bg) < 0.45 {
        "#475569"
    } else {
        "#CBD5E1"
    };
    let acc_hex = chart.accent.to_hash_hex();

    let _ = writeln!(
        body,
        "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"6\" fill=\"{card_bg}\" stroke=\"{border_col}\" stroke-width=\"1\"/>",
        rect.x, rect.y, rect.w, rect.h
    );
    let _ = writeln!(
        body,
        "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"14\" font-weight=\"bold\" fill=\"{card_ink}\">{}</text>",
        rect.x + 14.0,
        rect.y + 24.0,
        xml_escape(&truncate_chars(&chart.title, 42))
    );

    if chart.series.is_empty() {
        let _ = writeln!(
            body,
            "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"12\" fill=\"{border_col}\">No data</text>",
            rect.x + rect.w * 0.5,
            rect.y + rect.h * 0.5
        );
        return;
    }

    let pad_l = 32.0;
    let pad_r = 16.0;
    let pad_t = 40.0;
    let pad_b = 30.0;
    let cw = (rect.w - pad_l - pad_r).max(20.0);
    let ch = (rect.h - pad_t - pad_b).max(20.0);
    let plot_x = rect.x + pad_l;
    let plot_y = rect.y + pad_t;
    let max_val = chart
        .series
        .iter()
        .map(|(_, v)| if v.is_finite() { v.abs() } else { 0.0 })
        .fold(0.0_f64, f64::max)
        .max(1.0);

    match chart.kind {
        ChartKind::Bar => {
            let n = chart.series.len();
            let step = cw / n as f32;
            let bw = (step * 0.62).clamp(4.0, 48.0);
            let _ = writeln!(
                body,
                "<line x1=\"{plot_x:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{border_col}\" stroke-width=\"1\"/>",
                plot_y + ch,
                plot_x + cw,
                plot_y + ch
            );
            for (i, (label, val)) in chart.series.iter().enumerate() {
                let v = if val.is_finite() { *val } else { 0.0 };
                let bh = ((v.abs() / max_val) as f32 * ch).max(2.0);
                let bx = plot_x + i as f32 * step + (step - bw) * 0.5;
                let by = plot_y + ch - bh;
                let _ = writeln!(
                    body,
                    "<rect x=\"{bx:.1}\" y=\"{by:.1}\" width=\"{bw:.1}\" height=\"{bh:.1}\" rx=\"2\" fill=\"{acc_hex}\"/>"
                );
                let _ = writeln!(
                    body,
                    "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"10\" fill=\"{card_ink}\">{}</text>",
                    bx + bw * 0.5,
                    (by - 4.0).max(plot_y),
                    xml_escape(&format_chart_val(v))
                );
                let _ = writeln!(
                    body,
                    "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"10\" fill=\"{card_ink}\">{}</text>",
                    bx + bw * 0.5,
                    plot_y + ch + 14.0,
                    xml_escape(&truncate_chars(label, 8))
                );
            }
        }
        ChartKind::HorizontalBar => {
            let label_w = 64.0;
            let bar_area_w = (cw - label_w).max(20.0);
            let n = chart.series.len();
            let step = ch / n as f32;
            let bh = (step * 0.62).clamp(4.0, 28.0);
            for (i, (label, val)) in chart.series.iter().enumerate() {
                let v = if val.is_finite() { *val } else { 0.0 };
                let bw = ((v.abs() / max_val) as f32 * bar_area_w).max(2.0);
                let by = plot_y + i as f32 * step + (step - bh) * 0.5;
                let _ = writeln!(
                    body,
                    "<text x=\"{:.1}\" y=\"{:.1}\" dominant-baseline=\"central\" font-family=\"sans-serif\" font-size=\"10\" fill=\"{card_ink}\">{}</text>",
                    rect.x + 12.0,
                    by + bh * 0.5,
                    xml_escape(&truncate_chars(label, 10))
                );
                let _ = writeln!(
                    body,
                    "<rect x=\"{:.1}\" y=\"{by:.1}\" width=\"{bw:.1}\" height=\"{bh:.1}\" rx=\"2\" fill=\"{acc_hex}\"/>",
                    rect.x + 12.0 + label_w
                );
            }
        }
        ChartKind::Line => {
            let n = chart.series.len();
            let step = if n > 1 { cw / (n - 1) as f32 } else { cw };
            let _ = writeln!(
                body,
                "<line x1=\"{plot_x:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{border_col}\" stroke-width=\"1\"/>",
                plot_y + ch,
                plot_x + cw,
                plot_y + ch
            );
            let mut pts = Vec::with_capacity(n);
            for (i, (_, val)) in chart.series.iter().enumerate() {
                let v = if val.is_finite() { *val } else { 0.0 };
                let px = if n > 1 {
                    plot_x + i as f32 * step
                } else {
                    plot_x + cw * 0.5
                };
                let py = plot_y + ch - ((v.abs() / max_val) as f32 * ch);
                pts.push((px, py));
            }
            let poly = pts
                .iter()
                .map(|(px, py)| format!("{px:.1},{py:.1}"))
                .collect::<Vec<_>>()
                .join(" ");
            let _ = writeln!(
                body,
                "<polyline fill=\"none\" stroke=\"{acc_hex}\" stroke-width=\"2.5\" points=\"{poly}\"/>"
            );
            for (i, ((px, py), (label, _))) in pts.iter().zip(chart.series.iter()).enumerate() {
                let _ = writeln!(
                    body,
                    "<circle cx=\"{px:.1}\" cy=\"{py:.1}\" r=\"3.5\" fill=\"{acc_hex}\"/>"
                );
                if n <= 8 || i == 0 || i + 1 == n || i % 2 == 0 {
                    let _ = writeln!(
                        body,
                        "<text x=\"{px:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"10\" fill=\"{card_ink}\">{}</text>",
                        plot_y + ch + 14.0,
                        xml_escape(&truncate_chars(label, 8))
                    );
                }
            }
        }
        ChartKind::Pie => {
            let total: f64 = chart
                .series
                .iter()
                .map(|(_, v)| if v.is_finite() && *v > 0.0 { *v } else { 0.0 })
                .sum();
            let radius = (rect.h - pad_t - 16.0).min(rect.w * 0.42).max(20.0) * 0.5;
            let cx = rect.x + 20.0 + radius;
            let cy = plot_y + ch * 0.5;
            if total <= 0.0 {
                let _ = writeln!(
                    body,
                    "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{radius:.1}\" fill=\"none\" stroke=\"{border_col}\" stroke-width=\"6\"/>"
                );
                return;
            }
            let mut angle = -std::f64::consts::FRAC_PI_2;
            for (i, (label, val)) in chart.series.iter().enumerate() {
                let v = if val.is_finite() && *val > 0.0 {
                    *val
                } else {
                    0.0
                };
                let frac = v / total;
                let col = if i == 0 {
                    acc_hex.clone()
                } else {
                    PIE_PALETTE[i % PIE_PALETTE.len()].to_hash_hex()
                };
                if frac >= 0.9999 {
                    let _ = writeln!(
                        body,
                        "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{radius:.1}\" fill=\"{col}\"/>"
                    );
                } else if frac > 0.0 {
                    let sweep = frac * std::f64::consts::TAU;
                    let x1 = cx + radius * angle.cos() as f32;
                    let y1 = cy + radius * angle.sin() as f32;
                    let end = angle + sweep;
                    let x2 = cx + radius * end.cos() as f32;
                    let y2 = cy + radius * end.sin() as f32;
                    let large = if sweep > std::f64::consts::PI { 1 } else { 0 };
                    let _ = writeln!(
                        body,
                        "<path d=\"M {cx:.1} {cy:.1} L {x1:.1} {y1:.1} A {radius:.1} {radius:.1} 0 {large} 1 {x2:.1} {y2:.1} Z\" fill=\"{col}\" stroke=\"{card_bg}\" stroke-width=\"1\"/>"
                    );
                    angle = end;
                }
                let ly = plot_y + 8.0 + i as f32 * 16.0;
                if ly < rect.y + rect.h - 10.0 {
                    let lx = cx + radius + 16.0;
                    let _ = writeln!(
                        body,
                        "<rect x=\"{lx:.1}\" y=\"{:.1}\" width=\"10\" height=\"10\" rx=\"2\" fill=\"{col}\"/>",
                        ly - 8.0
                    );
                    let _ = writeln!(
                        body,
                        "<text x=\"{:.1}\" y=\"{ly:.1}\" font-family=\"sans-serif\" font-size=\"10\" fill=\"{card_ink}\">{} ({:.0}%)</text>",
                        lx + 14.0,
                        xml_escape(&truncate_chars(label, 12)),
                        frac * 100.0
                    );
                }
            }
        }
    }
}

/// Coordinate-transforming adapter over `PdfPage` so identical slide rendering
/// drives both full-size `960x540` slides and scaled handout previews.
struct ScaledPdfPage<'a> {
    page: &'a mut PdfPage,
    ox: f32,
    oy: f32,
    s: f32,
}

impl<'a> ScaledPdfPage<'a> {
    fn new(page: &'a mut PdfPage, ox: f32, oy: f32, s: f32) -> Self {
        Self { page, ox, oy, s }
    }

    fn px(&self, x: f32) -> f32 {
        self.ox + x * self.s
    }

    fn py(&self, y: f32) -> f32 {
        self.oy + y * self.s
    }

    fn ps(&self, v: f32) -> f32 {
        v * self.s
    }

    fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: ColorRgba) {
        self.page
            .fill_rect(self.px(x), self.py(y), self.ps(w), self.ps(h), color);
    }

    fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: ColorRgba, lw: f32) {
        self.page.stroke_rect(
            self.px(x),
            self.py(y),
            self.ps(w),
            self.ps(h),
            color,
            (lw * self.s).max(0.4),
        );
    }

    fn fill_rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: ColorRgba) {
        self.page.fill_rounded_rect(
            self.px(x),
            self.py(y),
            self.ps(w),
            self.ps(h),
            self.ps(r),
            color,
        );
    }

    fn stroke_rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        color: ColorRgba,
        lw: f32,
    ) {
        self.page.stroke_rounded_rect(
            self.px(x),
            self.py(y),
            self.ps(w),
            self.ps(h),
            self.ps(r),
            color,
            (lw * self.s).max(0.4),
        );
    }

    fn fill_ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, color: ColorRgba) {
        self.page
            .fill_ellipse(self.px(cx), self.py(cy), self.ps(rx), self.ps(ry), color);
    }

    fn stroke_ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, color: ColorRgba, lw: f32) {
        self.page.stroke_ellipse(
            self.px(cx),
            self.py(cy),
            self.ps(rx),
            self.ps(ry),
            color,
            (lw * self.s).max(0.4),
        );
    }

    fn fill_polygon(&mut self, pts: &[(f32, f32)], color: ColorRgba) {
        let scaled: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (self.px(x), self.py(y))).collect();
        self.page.fill_polygon(&scaled, color);
    }

    fn stroke_polygon(&mut self, pts: &[(f32, f32)], color: ColorRgba, lw: f32) {
        let scaled: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (self.px(x), self.py(y))).collect();
        self.page
            .stroke_polygon(&scaled, color, (lw * self.s).max(0.4));
    }

    fn draw_line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, color: ColorRgba, lw: f32) {
        self.page.draw_line(
            self.px(x1),
            self.py(y1),
            self.px(x2),
            self.py(y2),
            color,
            (lw * self.s).max(0.4),
        );
    }

    fn draw_text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        font: PdfFont,
        size: f32,
        color: ColorRgba,
    ) {
        self.page
            .draw_text(text, self.px(x), self.py(y), font, self.ps(size), color);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_wrapped_text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        max_w: f32,
        font: PdfFont,
        size: f32,
        lh: f32,
        color: ColorRgba,
    ) -> f32 {
        let next_y_page = self.page.draw_wrapped_text(
            text,
            self.px(x),
            self.py(y),
            self.ps(max_w),
            font,
            self.ps(size),
            lh,
            color,
        );
        (next_y_page - self.oy) / self.s
    }

    fn draw_chart(&mut self, spec: &ChartSpec, rect: SlideRect) {
        self.page.draw_chart(
            spec,
            self.px(rect.x),
            self.py(rect.y),
            self.ps(rect.w),
            self.ps(rect.h),
        );
    }

    fn draw_table(&mut self, rows: &[Vec<String>], rect: SlideRect) {
        let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
        let cw = self.ps(rect.w / cols as f32);
        let widths = vec![cw; cols];
        let fs = (9.5 * self.s).max(5.5);
        self.page
            .draw_table(self.px(rect.x), self.py(rect.y), &widths, rows, true, fs);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Presentation {
    pub title: String,
    pub author: String,
    pub theme: DeckTheme,
    pub slides: Vec<Slide>,
    pub active_slide: usize,
    pub grid_snap: bool,
    pub grid_size: f32,
    #[serde(default)]
    pub master: Option<SlideMaster>,
}

impl Default for Presentation {
    fn default() -> Self {
        Self::new("Untitled Presentation")
    }
}

impl Presentation {
    pub fn new(title: &str) -> Self {
        let mut s1 = Slide::new(title, SlideLayout::Title);
        s1.subtitle = "Created completely offline with Vellum Deck".into();
        s1.notes = "Opening slide.".into();

        let mut s2 = Slide::new("Key Highlights", SlideLayout::TitleAndContent);
        s2.bullets = vec![
            "Ultra-lightweight native Rust binary".into(),
            "Zero cloud dependencies or telemetry".into(),
            "Fast PDF, PPTX, ODP, and SVG export".into(),
        ];

        Self {
            title: title.to_string(),
            author: "Local User".to_string(),
            theme: DeckTheme::default(),
            slides: vec![s1, s2],
            active_slide: 0,
            grid_snap: true,
            grid_size: 16.0,
            master: None,
        }
    }

    /// Adds a new slide configured with the given [`LayoutPreset`] and active master (if any).
    pub fn add_slide_with_preset(&mut self, preset: LayoutPreset) -> usize {
        let idx = self.slides.len() + 1;
        let mut s = Slide::new(format!("Slide {idx}"), preset.to_slide_layout());
        let master = self.master.clone().unwrap_or_default();
        apply_layout_preset(&mut s, preset, &master);
        self.slides.push(s);
        self.active_slide = self.slides.len() - 1;
        self.active_slide
    }

    /// Applies the presentation's [`SlideMaster`] (or default master) to a single slide.
    pub fn apply_master_to_slide(&mut self, slide_idx: usize) -> bool {
        let total = self.slides.len();
        let Some(slide) = self.slides.get_mut(slide_idx) else {
            return false;
        };
        let master = self.master.clone().unwrap_or_default();
        apply_master_to_slide(&master, slide, slide_idx + 1, total);
        true
    }

    /// Applies the presentation's [`SlideMaster`] (or default master) to every slide.
    pub fn apply_master_to_all(&mut self) {
        let total = self.slides.len();
        let master = self.master.clone().unwrap_or_default();
        for (i, slide) in self.slides.iter_mut().enumerate() {
            apply_master_to_slide(&master, slide, i + 1, total);
        }
    }

    /// Searches all slides (titles, subtitles, bullets, shapes, tables, notes).
    pub fn find_text(&self, query: &str, case_sensitive: bool) -> Vec<FindMatch> {
        find_in_deck(&self.slides, query, case_sensitive)
    }

    /// Replaces `query` with `replacement` across all slides.
    pub fn replace_text(
        &mut self,
        query: &str,
        replacement: &str,
        case_sensitive: bool,
    ) -> ReplaceSummary {
        replace_in_deck(&mut self.slides, query, replacement, case_sensitive)
    }

    pub fn add_slide(&mut self, layout: SlideLayout) -> usize {
        let idx = self.slides.len() + 1;
        let mut s = Slide::new(format!("Slide {idx}"), layout);
        if layout == SlideLayout::TitleAndContent {
            s.bullets.push("Add your key point here".into());
        }
        self.slides.push(s);
        self.active_slide = self.slides.len() - 1;
        self.active_slide
    }

    /// Duplicates the slide at `idx` with fresh slide/element IDs and independent
    /// remapped `group_id`s, inserting immediately after `idx`.
    pub fn duplicate_slide(&mut self, idx: usize) -> Option<usize> {
        let mut copy = self.slides.get(idx)?.clone();
        copy.id = vellum_core::next_id();
        let mut gid_map: HashMap<u64, u64> = HashMap::new();
        let mut id_map: HashMap<u64, u64> = HashMap::new();
        for el in &mut copy.elements {
            let old_id = el.id;
            let new_id = vellum_core::next_id();
            id_map.insert(old_id, new_id);
            el.id = new_id;
            if let Some(old_gid) = el.group_id {
                let new_gid = *gid_map.entry(old_gid).or_insert_with(vellum_core::next_id);
                el.group_id = Some(new_gid);
            }
        }
        let mut remapped_rotations = HashMap::new();
        for (old_id, deg) in copy.element_rotations {
            if let Some(&new_id) = id_map.get(&old_id) {
                remapped_rotations.insert(new_id, deg);
            }
        }
        copy.element_rotations = remapped_rotations;
        for anim in &mut copy.animations {
            if let Some(&new_id) = id_map.get(&anim.element_id) {
                anim.element_id = new_id;
            }
        }
        let insert_at = idx + 1;
        self.slides.insert(insert_at, copy);
        self.active_slide = insert_at;
        Some(insert_at)
    }

    /// Deletes the slide at `idx`, preserving at least one slide in the deck.
    pub fn delete_slide(&mut self, idx: usize) -> bool {
        if self.slides.len() <= 1 || idx >= self.slides.len() {
            return false;
        }
        self.slides.remove(idx);
        if self.active_slide >= self.slides.len() {
            self.active_slide = self.slides.len() - 1;
        }
        true
    }

    pub fn move_slide(&mut self, from: usize, to: usize) {
        if from < self.slides.len() && to < self.slides.len() && from != to {
            let slide = self.slides.remove(from);
            self.slides.insert(to, slide);
            self.active_slide = to;
        }
    }

    pub fn snap(&self, v: f32) -> f32 {
        if self.grid_snap && self.grid_size > 1.0 {
            (v / self.grid_size).round() * self.grid_size
        } else {
            v
        }
    }

    fn export_warnings(&self, format_name: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut has_sub = false;
        let mut shapes = 0usize;
        let mut charts = 0usize;
        let mut tables = 0usize;
        for s in &self.slides {
            if !s.subtitle.trim().is_empty() {
                has_sub = true;
            }
            shapes += s.elements.len();
            if s.chart.is_some() {
                charts += 1;
            }
            if s.table.is_some() {
                tables += 1;
            }
        }
        if has_sub {
            warnings.push(format!(
                "{format_name} export writes subtitles as the first body paragraph."
            ));
        }
        if shapes > 0 {
            warnings.push(format!(
                "{shapes} shape element(s) are omitted from {format_name} export (use .vdck, SVG, or PDF for full fidelity)."
            ));
        }
        if charts > 0 {
            warnings.push(format!(
                "{charts} embedded chart(s) are omitted from {format_name} export."
            ));
        }
        if tables > 0 {
            warnings.push(format!(
                "{tables} embedded table(s) are omitted from {format_name} export."
            ));
        }
        warnings
    }

    fn to_slide_text_data(&self) -> Vec<SlideTextData> {
        self.slides
            .iter()
            .map(|s| SlideTextData {
                title: s.title.clone(),
                bullets: if s.subtitle.is_empty() {
                    s.bullets.clone()
                } else {
                    let mut b = vec![s.subtitle.clone()];
                    b.extend(s.bullets.clone());
                    b
                },
                notes: s.notes.clone(),
            })
            .collect()
    }

    fn from_slide_text_data(title: &str, imported: Vec<SlideTextData>) -> Self {
        let mut deck = Self::new(title);
        deck.slides = imported
            .into_iter()
            .enumerate()
            .map(|(i, mut s)| {
                if i == 0 && s.bullets.len() == 1 {
                    let mut sl = Slide::new(s.title, SlideLayout::Title);
                    sl.subtitle = s.bullets.remove(0);
                    sl.notes = s.notes;
                    sl
                } else {
                    let mut sl = Slide::new(s.title, SlideLayout::TitleAndContent);
                    sl.bullets = s.bullets;
                    sl.notes = s.notes;
                    sl
                }
            })
            .collect();
        if deck.slides.is_empty() {
            deck.slides.push(Slide::new("Slide 1", SlideLayout::Title));
        }
        deck.active_slide = 0;
        deck
    }

    pub fn export_pptx_bytes(&self) -> Result<Vec<u8>> {
        export_pptx(&self.to_slide_text_data())
    }

    pub fn export_pptx_with_warnings(&self) -> Result<(Vec<u8>, Vec<String>)> {
        Ok((self.export_pptx_bytes()?, self.export_warnings("PPTX")))
    }

    pub fn import_pptx_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_slide_text_data(title, import_pptx(bytes)?))
    }

    pub fn import_pptx_with_warnings(title: &str, bytes: &[u8]) -> Result<(Self, Vec<String>)> {
        let deck = Self::import_pptx_bytes(title, bytes)?;
        let warnings = vec![
            "PPTX import is text/notes only; layouts, shapes, charts, tables, and themes are not preserved (non-title subtitles may appear as bullets)."
                .into(),
        ];
        Ok((deck, warnings))
    }

    pub fn export_odp_bytes(&self) -> Result<Vec<u8>> {
        export_odp(&self.to_slide_text_data())
    }

    pub fn export_odp_with_warnings(&self) -> Result<(Vec<u8>, Vec<String>)> {
        Ok((self.export_odp_bytes()?, self.export_warnings("ODP")))
    }

    pub fn import_odp_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_slide_text_data(title, import_odp(bytes)?))
    }

    pub fn import_odp_with_warnings(title: &str, bytes: &[u8]) -> Result<(Self, Vec<String>)> {
        let deck = Self::import_odp_bytes(title, bytes)?;
        let warnings = vec![
            "ODP import is text/notes only; layouts, shapes, charts, tables, and themes are not preserved (non-title subtitles may appear as bullets)."
                .into(),
        ];
        Ok((deck, warnings))
    }

    fn render_slide_content(
        &self,
        sp: &mut ScaledPdfPage<'_>,
        slide: &Slide,
        idx: usize,
        total: usize,
    ) {
        let bg = slide.background_override.unwrap_or(self.theme.background);
        let title_col = contrasting_text_color(bg, self.theme.title_color);
        let body_col = contrasting_text_color(bg, self.theme.body_color);
        let zones = content_zones(slide);

        sp.fill_rect(0.0, 0.0, SLIDE_WIDTH, SLIDE_HEIGHT, bg);
        sp.fill_rect(0.0, 0.0, SLIDE_WIDTH, 10.0, self.theme.accent);

        match slide.layout {
            SlideLayout::Title => {
                sp.fill_rect(72.0, 152.0, 84.0, 6.0, self.theme.accent);
                sp.draw_wrapped_text(
                    &slide.title,
                    72.0,
                    174.0,
                    816.0,
                    PdfFont::HelveticaBold,
                    38.0,
                    1.2,
                    title_col,
                );
                if !slide.subtitle.trim().is_empty() {
                    sp.draw_wrapped_text(
                        &slide.subtitle,
                        72.0,
                        236.0,
                        816.0,
                        PdfFont::Helvetica,
                        20.0,
                        1.35,
                        body_col,
                    );
                }
            }
            SlideLayout::SectionHeader => {
                sp.fill_rect(0.0, 10.0, 24.0, SLIDE_HEIGHT - 10.0, self.theme.accent);
                sp.draw_wrapped_text(
                    &slide.title,
                    72.0,
                    182.0,
                    816.0,
                    PdfFont::HelveticaBold,
                    36.0,
                    1.2,
                    title_col,
                );
                sp.draw_line(72.0, 238.0, 260.0, 238.0, self.theme.accent, 3.0);
                if !slide.subtitle.trim().is_empty() {
                    sp.draw_wrapped_text(
                        &slide.subtitle,
                        72.0,
                        256.0,
                        816.0,
                        PdfFont::Helvetica,
                        20.0,
                        1.35,
                        body_col,
                    );
                }
            }
            SlideLayout::TitleAndContent | SlideLayout::TwoColumn => {
                sp.draw_text(
                    &slide.title,
                    64.0,
                    44.0,
                    PdfFont::HelveticaBold,
                    28.0,
                    title_col,
                );
                sp.draw_line(64.0, 92.0, 896.0, 92.0, self.theme.accent, 2.0);
                if !slide.subtitle.trim().is_empty() {
                    sp.draw_text(
                        &slide.subtitle,
                        64.0,
                        102.0,
                        PdfFont::HelveticaOblique,
                        15.0,
                        body_col,
                    );
                }
            }
            SlideLayout::Blank => {}
        }

        if !slide.bullets.is_empty() && zones.bullets_w > 0.0 {
            if slide.layout == SlideLayout::TwoColumn
                && zones.table_rect.is_none()
                && zones.chart_rect.is_none()
            {
                let mid = slide.bullets.len().div_ceil(2);
                sp.draw_line(
                    480.0,
                    zones.bullets_y,
                    480.0,
                    zones.bullets_max_y.min(460.0),
                    ColorRgba::rgb(203, 213, 225),
                    0.75,
                );
                let mut ly = zones.bullets_y;
                for b in &slide.bullets[..mid] {
                    if ly > zones.bullets_max_y {
                        break;
                    }
                    ly = sp.draw_wrapped_text(
                        &format!("*  {b}"),
                        72.0,
                        ly,
                        384.0,
                        PdfFont::Helvetica,
                        16.5,
                        1.38,
                        body_col,
                    );
                    ly += 8.0;
                }
                let mut ry = zones.bullets_y;
                for b in &slide.bullets[mid..] {
                    if ry > zones.bullets_max_y {
                        break;
                    }
                    ry = sp.draw_wrapped_text(
                        &format!("*  {b}"),
                        504.0,
                        ry,
                        384.0,
                        PdfFont::Helvetica,
                        16.5,
                        1.38,
                        body_col,
                    );
                    ry += 8.0;
                }
            } else {
                let mut y = zones.bullets_y;
                for b in &slide.bullets {
                    if y > zones.bullets_max_y {
                        break;
                    }
                    y = sp.draw_wrapped_text(
                        &format!("*  {b}"),
                        zones.bullets_x + 12.0,
                        y,
                        (zones.bullets_w - 16.0).max(60.0),
                        PdfFont::Helvetica,
                        16.5,
                        1.38,
                        body_col,
                    );
                    y += 8.0;
                }
            }
        }

        if let (Some(chart), Some(rect)) = (&slide.chart, zones.chart_rect) {
            sp.draw_chart(chart, rect);
        }
        if let (Some(tbl), Some(rect)) = (&slide.table, zones.table_rect) {
            sp.draw_table(tbl, rect);
        }

        for el in &slide.elements {
            match el.shape {
                ShapeKind::Rectangle => {
                    sp.fill_rect(el.x, el.y, el.w, el.h, el.fill);
                    sp.stroke_rect(el.x, el.y, el.w, el.h, el.stroke, 1.25);
                }
                ShapeKind::RoundedRect => {
                    let r = 8.0_f32.min(el.w * 0.5).min(el.h * 0.5);
                    sp.fill_rounded_rect(el.x, el.y, el.w, el.h, r, el.fill);
                    sp.stroke_rounded_rect(el.x, el.y, el.w, el.h, r, el.stroke, 1.25);
                }
                ShapeKind::Ellipse => {
                    let cx = el.x + el.w * 0.5;
                    let cy = el.y + el.h * 0.5;
                    sp.fill_ellipse(cx, cy, el.w * 0.5, el.h * 0.5, el.fill);
                    sp.stroke_ellipse(cx, cy, el.w * 0.5, el.h * 0.5, el.stroke, 1.25);
                }
                ShapeKind::Arrow => {
                    let pts = arrow_polygon(el.x, el.y, el.w, el.h);
                    sp.fill_polygon(&pts, el.fill);
                    sp.stroke_polygon(&pts, el.stroke, 1.25);
                }
                ShapeKind::Callout => {
                    let pts = callout_polygon(el.x, el.y, el.w, el.h);
                    sp.fill_polygon(&pts, el.fill);
                    sp.stroke_polygon(&pts, el.stroke, 1.25);
                }
            }
            if !el.text.is_empty() {
                let text_w = estimate_text_width(&el.text, PdfFont::Helvetica, el.font_size);
                let tx = el.x + ((el.w - text_w) * 0.5).max(6.0);
                let usable_h = match el.shape {
                    ShapeKind::Callout => el.h - (el.h * 0.24).clamp(6.0, 22.0),
                    _ => el.h,
                };
                let ty = el.y + ((usable_h - el.font_size) * 0.5).max(4.0);
                if text_w <= el.w - 12.0 {
                    sp.draw_text(
                        &el.text,
                        tx,
                        ty,
                        PdfFont::Helvetica,
                        el.font_size,
                        el.text_color,
                    );
                } else {
                    sp.draw_wrapped_text(
                        &el.text,
                        el.x + 6.0,
                        el.y + 6.0,
                        (el.w - 12.0).max(16.0),
                        PdfFont::Helvetica,
                        el.font_size,
                        1.2,
                        el.text_color,
                    );
                }
            }
        }

        sp.draw_text(
            &format!("{}  |  {} / {}", self.title, idx + 1, total),
            64.0,
            508.0,
            PdfFont::Helvetica,
            10.0,
            body_col,
        );
    }

    pub fn to_pdf(&self) -> PdfDocument {
        let mut doc = PdfDocument::new(&self.title);
        doc.author = self.author.clone();
        doc.set_creator("Vellum Deck");
        doc.set_subject(format!(
            "{} presentation ({} slide{})",
            self.theme.name,
            self.slides.len(),
            if self.slides.len() == 1 { "" } else { "s" }
        ));
        let total = self.slides.len();
        for (idx, slide) in self.slides.iter().enumerate() {
            let mut page = PdfPage::new(SLIDE_WIDTH, SLIDE_HEIGHT);
            let mut sp = ScaledPdfPage::new(&mut page, 0.0, 0.0, 1.0);
            self.render_slide_content(&mut sp, slide, idx, total);
            doc.add_page(page);
        }
        doc
    }

    /// Exports a US Letter portrait handout PDF with each slide framed on top
    /// and its speaker notes cleanly printed underneath.
    pub fn to_handout_pdf(&self) -> PdfDocument {
        let mut doc = PdfDocument::new(&format!("{} — Handout", self.title));
        doc.author = self.author.clone();
        doc.set_creator("Vellum Deck");
        doc.set_subject(format!(
            "Speaker handout ({} slide{})",
            self.slides.len(),
            if self.slides.len() == 1 { "" } else { "s" }
        ));
        let total = self.slides.len();
        let page_w = 612.0;
        let page_h = 792.0;
        let preview_w = 516.0;
        let scale = preview_w / SLIDE_WIDTH;
        let preview_h = SLIDE_HEIGHT * scale;
        let ox = (page_w - preview_w) * 0.5;
        let oy = 68.0;

        for (idx, slide) in self.slides.iter().enumerate() {
            let mut page = PdfPage::new(page_w, page_h);
            page.draw_text(
                &format!("Slide {} of {total}: {}", idx + 1, slide.title),
                ox,
                46.0,
                PdfFont::HelveticaBold,
                12.0,
                ColorRgba::rgb(15, 23, 42),
            );
            {
                let mut sp = ScaledPdfPage::new(&mut page, ox, oy, scale);
                self.render_slide_content(&mut sp, slide, idx, total);
            }
            page.stroke_rect(
                ox,
                oy,
                preview_w,
                preview_h,
                ColorRgba::rgb(148, 163, 184),
                0.75,
            );

            let notes_top = oy + preview_h + 26.0;
            page.draw_text(
                "Speaker Notes",
                ox,
                notes_top,
                PdfFont::HelveticaBold,
                12.0,
                self.theme.accent,
            );
            page.draw_line(
                ox,
                notes_top + 18.0,
                ox + preview_w,
                notes_top + 18.0,
                self.theme.accent,
                1.0,
            );
            let box_y = notes_top + 28.0;
            let box_h = (page_h - box_y - 54.0).max(120.0);
            page.fill_rounded_rect(
                ox,
                box_y,
                preview_w,
                box_h,
                6.0,
                ColorRgba::rgb(248, 250, 252),
            );
            page.stroke_rounded_rect(
                ox,
                box_y,
                preview_w,
                box_h,
                6.0,
                ColorRgba::rgb(203, 213, 225),
                0.75,
            );
            let note_text = if slide.notes.trim().is_empty() {
                "(No speaker notes)"
            } else {
                slide.notes.as_str()
            };
            let note_font = if slide.notes.trim().is_empty() {
                PdfFont::HelveticaOblique
            } else {
                PdfFont::Helvetica
            };
            let note_col = if slide.notes.trim().is_empty() {
                ColorRgba::rgb(100, 116, 139)
            } else {
                ColorRgba::rgb(30, 41, 59)
            };
            page.draw_wrapped_text(
                note_text,
                ox + 14.0,
                box_y + 14.0,
                preview_w - 28.0,
                note_font,
                11.0,
                1.45,
                note_col,
            );
            page.draw_header_footer(
                &self.title,
                &format!(
                    "Layout: {}  •  Transition: {}",
                    slide.layout.label(),
                    slide.transition.label()
                ),
                idx + 1,
                total,
            );
            doc.add_page(page);
        }
        doc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_el(id: u64, x: f32, y: f32, w: f32, h: f32, shape: ShapeKind) -> SlideElement {
        SlideElement {
            id,
            x,
            y,
            w,
            h,
            text: format!("El {id}"),
            shape,
            fill: ColorRgba::rgb(254, 243, 199),
            stroke: ColorRgba::ACCENT_AMBER,
            text_color: ColorRgba::BLACK,
            font_size: 12.0,
            group_id: None,
        }
    }

    #[test]
    fn deck_pptx_odp_svg_and_layers() {
        let mut deck = Presentation::new("Launch Deck");
        deck.slides[0].notes = "Welcome note".into();
        let s = &mut deck.slides[1];
        s.elements.push(SlideElement {
            id: 1,
            x: 40.0,
            y: 200.0,
            w: 100.0,
            h: 40.0,
            text: "A".into(),
            shape: ShapeKind::Rectangle,
            fill: ColorRgba::WHITE,
            stroke: ColorRgba::BLACK,
            text_color: ColorRgba::BLACK,
            font_size: 12.0,
            group_id: None,
        });
        s.elements.push(SlideElement {
            id: 2,
            x: 300.0,
            y: 200.0,
            w: 100.0,
            h: 40.0,
            text: "B".into(),
            shape: ShapeKind::Ellipse,
            fill: ColorRgba::WHITE,
            stroke: ColorRgba::BLACK,
            text_color: ColorRgba::BLACK,
            font_size: 12.0,
            group_id: None,
        });
        s.send_to_back(1);
        assert_eq!(s.elements[0].id, 2);
        let svg = s.to_svg(&deck.theme);
        assert!(svg.contains("<svg"));

        let pptx = deck.export_pptx_bytes().unwrap();
        let back = Presentation::import_pptx_bytes("Launch Deck", &pptx).unwrap();
        assert_eq!(back.slides[0].notes, "Welcome note");

        let odp = deck.export_odp_bytes().unwrap();
        let oback = Presentation::import_odp_bytes("Launch Deck", &odp).unwrap();
        assert_eq!(oback.slides.len(), 2);
    }

    #[test]
    fn svg_renders_distinct_shapes_subtitle_table_and_chart() {
        let mut slide = Slide::new("Q1 <Review> & \"Plan\"", SlideLayout::TitleAndContent);
        slide.subtitle = "Sub & Title".into();
        slide.bullets = vec!["Growth > 20%".into()];
        slide.elements = vec![
            mk_el(1, 20.0, 320.0, 80.0, 40.0, ShapeKind::Rectangle),
            mk_el(2, 120.0, 320.0, 80.0, 40.0, ShapeKind::RoundedRect),
            mk_el(3, 220.0, 320.0, 80.0, 40.0, ShapeKind::Ellipse),
            mk_el(4, 320.0, 320.0, 80.0, 40.0, ShapeKind::Arrow),
            mk_el(5, 420.0, 320.0, 80.0, 50.0, ShapeKind::Callout),
        ];
        slide.table = Some(vec![
            vec!["Metric".into(), "Value".into()],
            vec!["A & B".into(), "42".into()],
        ]);
        slide.chart = Some(ChartSpec {
            title: "Sales <Q1>".into(),
            kind: ChartKind::Bar,
            series: vec![("Jan".into(), 10.0), ("Feb".into(), 20.0)],
            accent: ColorRgba::ACCENT_TEAL,
        });

        let svg = slide.to_svg(&DeckTheme::vellum_light());
        assert!(svg.contains("Q1 &lt;Review&gt; &amp; &quot;Plan&quot;"));
        assert!(svg.contains("Sub &amp; Title"));
        assert!(svg.contains("Growth &gt; 20%"));
        assert!(svg.contains("rx=\"8.0\""));
        assert!(svg.contains("<ellipse "));
        assert!(svg.contains("<polygon "));
        assert!(svg.contains("<path "));
        assert!(svg.contains("A &amp; B"));
        assert!(svg.contains("Sales &lt;Q1&gt;"));

        // Ensure line and pie chart SVGs also emit distinct primitives.
        slide.chart.as_mut().unwrap().kind = ChartKind::Line;
        assert!(
            slide
                .to_svg(&DeckTheme::vellum_light())
                .contains("<polyline ")
        );
        slide.chart.as_mut().unwrap().kind = ChartKind::Pie;
        let pie_svg = slide.to_svg(&DeckTheme::vellum_light());
        assert!(pie_svg.contains("33%") && pie_svg.contains("67%"));
    }

    #[test]
    fn pdf_and_handout_pdf_valid_across_all_layouts() {
        let mut deck = Presentation::new("All Layouts");
        deck.slides[0].subtitle = "Opening subtitle".into();
        deck.slides[0].notes = "Speaker intro note".into();

        let mut two_col = Slide::new("Two Col", SlideLayout::TwoColumn);
        two_col.bullets = vec!["L1".into(), "L2".into(), "R1".into(), "R2".into()];
        two_col.elements = vec![
            mk_el(10, 60.0, 320.0, 120.0, 48.0, ShapeKind::RoundedRect),
            mk_el(11, 200.0, 320.0, 120.0, 48.0, ShapeKind::Ellipse),
            mk_el(12, 340.0, 320.0, 120.0, 48.0, ShapeKind::Arrow),
            mk_el(13, 480.0, 320.0, 120.0, 58.0, ShapeKind::Callout),
        ];
        two_col.notes = "Discuss both columns.".into();
        deck.slides.push(two_col);

        let mut sec = Slide::new("Section Two", SlideLayout::SectionHeader);
        sec.subtitle = "Deep Dive".into();
        deck.slides.push(sec);

        let mut blank = Slide::new("Hidden Title", SlideLayout::Blank);
        blank.chart = Some(ChartSpec {
            title: "Trend".into(),
            kind: ChartKind::Line,
            series: vec![("Q1".into(), 10.0), ("Q2".into(), 30.0)],
            accent: ColorRgba::ACCENT_BLUE,
        });
        blank.table = Some(vec![
            vec!["Item".into(), "Cost".into()],
            vec!["Server".into(), "0".into()],
        ]);
        deck.slides.push(blank);

        let pdf = deck.to_pdf();
        assert_eq!(pdf.creator, "Vellum Deck");
        assert!(pdf.subject.contains("slides"));
        let bytes = pdf.to_bytes().unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("%%EOF"));
        assert!(text.contains("Speaker") || text.contains("All Layouts"));
        // Rounded rect stroke and ellipse use Bezier curve operator `c`.
        assert!(text.contains(" c "));
        assert!(text.contains("Vellum Deck"));

        let handout = deck.to_handout_pdf();
        assert_eq!(handout.pages.len(), deck.slides.len());
        let hbytes = handout.to_bytes().unwrap();
        let htext = String::from_utf8_lossy(&hbytes);
        assert!(htext.starts_with("%PDF-1.4"));
        assert!(htext.contains("Speaker intro note"));
        assert!(htext.contains("Discuss both columns."));
    }

    #[test]
    fn align_distribute_and_zorder_helpers() {
        let mut s = Slide::new("Arrange", SlideLayout::Blank);
        s.elements = vec![
            mk_el(1, 20.0, 100.0, 80.0, 40.0, ShapeKind::Rectangle),
            mk_el(2, 180.0, 140.0, 160.0, 60.0, ShapeKind::Rectangle),
            mk_el(3, 500.0, 120.0, 60.0, 30.0, ShapeKind::Rectangle),
        ];

        // Distribute horizontally respecting actual widths (80, 160, 60) in [0, 500]:
        // total_w = 300, remaining = 200, gap = 100.
        s.distribute_horizontally(0.0, 500.0);
        assert!((s.elements[0].x - 0.0).abs() < 0.01);
        assert!((s.elements[1].x - 180.0).abs() < 0.01);
        assert!((s.elements[2].x - 440.0).abs() < 0.01);

        // Selected align left/right/top/bottom.
        s.align_selected_left(Some(&[1, 2]));
        assert!((s.elements[1].x - 180.0).abs() < 0.01);
        assert!((s.elements[2].x - 180.0).abs() < 0.01);
        s.align_selected_top(Some(&[0, 1]));
        assert!((s.elements[0].y - 100.0).abs() < 0.01);
        assert!((s.elements[1].y - 100.0).abs() < 0.01);

        // Selected vertical distribution respecting heights.
        s.elements[0].y = 0.0;
        s.elements[0].h = 40.0;
        s.elements[1].y = 50.0;
        s.elements[1].h = 20.0;
        s.elements[2].y = 200.0;
        s.elements[2].h = 60.0;
        // span = 260, total_h = 120, gap = 70 -> ys: 0, 110, 200
        s.distribute_selected_vertically(Some(&[0, 1, 2]));
        assert!((s.elements[0].y - 0.0).abs() < 0.01);
        assert!((s.elements[1].y - 110.0).abs() < 0.01);
        assert!((s.elements[2].y - 200.0).abs() < 0.01);

        // Z-order returns new index accurately.
        assert_eq!(s.bring_forward(0), Some(1));
        assert_eq!(s.elements[1].id, 1);
        assert_eq!(s.send_backward(1), Some(0));
        assert_eq!(s.elements[0].id, 1);
        assert_eq!(s.send_backward(0), Some(0));
        assert_eq!(s.bring_to_front_returning(0), Some(2));
        assert_eq!(s.elements[2].id, 1);
        assert_eq!(s.send_to_back_returning(2), Some(0));
        assert_eq!(s.elements[0].id, 1);
        assert_eq!(s.bring_forward(99), None);
        assert_eq!(s.send_backward(99), None);
    }

    #[test]
    fn group_ungroup_and_slide_management() {
        let mut deck = Presentation::new("Groups");
        let s = &mut deck.slides[0];
        s.elements = vec![
            mk_el(1, 0.0, 0.0, 60.0, 40.0, ShapeKind::Rectangle),
            mk_el(2, 80.0, 0.0, 60.0, 40.0, ShapeKind::Rectangle),
            mk_el(3, 160.0, 0.0, 60.0, 40.0, ShapeKind::Rectangle),
        ];
        assert_eq!(s.group_elements(&[0]), None);
        let gid = s.group_elements(&[0, 2]).unwrap();
        assert_eq!(s.group_members(gid), vec![0, 2]);

        let dup = deck.duplicate_slide(0).unwrap();
        assert_eq!(dup, 1);
        let dup_gid = deck.slides[1].elements[0].group_id.unwrap();
        assert_ne!(dup_gid, gid);
        assert_ne!(deck.slides[1].elements[0].id, deck.slides[0].elements[0].id);
        assert_eq!(deck.slides[1].group_members(dup_gid), vec![0, 2]);

        assert_eq!(deck.slides[0].ungroup_elements(&[0]), 2);
        assert!(deck.slides[0].group_members(gid).is_empty());

        while deck.slides.len() > 1 {
            assert!(deck.delete_slide(0));
        }
        assert_eq!(deck.slides.len(), 1);
        assert!(!deck.delete_slide(0));
        assert_eq!(deck.slides.len(), 1);
    }

    #[test]
    fn contrast_helpers_adapt_to_dark_and_light_bg() {
        let midnight = DeckTheme::midnight().background;
        let light = DeckTheme::vellum_light().background;
        assert!(relative_luminance(midnight) < 0.1);
        assert!(relative_luminance(light) > 0.9);
        assert!(relative_luminance(contrasting_text_color(midnight, ColorRgba::BLACK)) > 0.8);
        assert!(relative_luminance(contrasting_text_color(light, ColorRgba::WHITE)) < 0.1);
        assert_eq!(
            contrasting_text_color(light, ColorRgba::rgb(15, 23, 42)),
            ColorRgba::rgb(15, 23, 42)
        );
    }

    #[test]
    fn pptx_odp_subtitle_and_warnings() {
        let mut deck = Presentation::new("Sub Test");
        deck.slides[0].subtitle = "My Subtitle".into();
        deck.slides[1]
            .elements
            .push(mk_el(1, 40.0, 200.0, 100.0, 40.0, ShapeKind::Rectangle));

        let (pptx, warnings) = deck.export_pptx_with_warnings().unwrap();
        assert!(warnings.iter().any(|w| w.contains("subtitle")));
        assert!(warnings.iter().any(|w| w.contains("shape")));
        let (back, iw) = Presentation::import_pptx_with_warnings("Sub Test", &pptx).unwrap();
        assert!(!iw.is_empty());
        assert_eq!(back.slides[0].layout, SlideLayout::Title);
        assert_eq!(back.slides[0].subtitle, "My Subtitle");

        let (odp, ow) = deck.export_odp_with_warnings().unwrap();
        assert!(!ow.is_empty());
        let (oback, oiw) = Presentation::import_odp_with_warnings("Sub Test", &odp).unwrap();
        assert!(!oiw.is_empty());
        assert_eq!(oback.slides[0].subtitle, "My Subtitle");
    }

    #[test]
    fn align_and_distribute_by_id_exact_and_edge_cases() {
        let mut s = Slide::new("Align IDs", SlideLayout::Blank);
        s.elements = vec![
            mk_el(10, 40.0, 100.0, 80.0, 40.0, ShapeKind::Rectangle),
            mk_el(20, 200.0, 160.0, 120.0, 60.0, ShapeKind::Rectangle),
            mk_el(30, 500.0, 220.0, 100.0, 80.0, ShapeKind::Rectangle),
        ];

        // <3 elements edge case for distribute: no-op, returns 0.
        let orig_x0 = s.elements[0].x;
        let orig_x1 = s.elements[1].x;
        assert_eq!(
            s.distribute_elements_by_id(&[10, 20], DistributeMode::Horizontal),
            0
        );
        assert!((s.elements[0].x - orig_x0).abs() < 0.001_f32);
        assert!((s.elements[1].x - orig_x1).abs() < 0.001_f32);
        assert_eq!(
            s.distribute_elements_by_id(&[10], DistributeMode::Vertical),
            0
        );

        // Horizontal distribute on 3 elements:
        // start = 40, end = 600, span = 560, total_w = 300, gap = 130
        // xs: 40, 250, 500
        assert_eq!(
            s.distribute_elements_by_id(&[10, 20, 30], DistributeMode::Horizontal),
            3
        );
        assert!((s.elements[0].x - 40.0_f32).abs() < 0.01_f32);
        assert!((s.elements[1].x - 250.0_f32).abs() < 0.01_f32);
        assert!((s.elements[2].x - 500.0_f32).abs() < 0.01_f32);

        // Vertical distribute on 3 elements:
        // start = 100, end = 300, span = 200, total_h = 180, gap = 10
        // ys: 100, 150, 220
        assert_eq!(
            s.distribute_elements_by_id(&[10, 20, 30], DistributeMode::Vertical),
            3
        );
        assert!((s.elements[0].y - 100.0_f32).abs() < 0.01_f32);
        assert!((s.elements[1].y - 150.0_f32).abs() < 0.01_f32);
        assert!((s.elements[2].y - 220.0_f32).abs() < 0.01_f32);

        // Align modes on selection.
        assert_eq!(s.align_elements_by_id(&[10, 20], AlignMode::Left), 2);
        assert!((s.elements[0].x - 40.0_f32).abs() < 0.01_f32);
        assert!((s.elements[1].x - 40.0_f32).abs() < 0.01_f32);

        assert_eq!(s.align_elements_by_id(&[10, 30], AlignMode::Right), 2);
        // right = 500 + 100 = 600 -> el 10 x = 520, el 30 x = 500
        assert!((s.elements[0].x - 520.0_f32).abs() < 0.01_f32);
        assert!((s.elements[2].x - 500.0_f32).abs() < 0.01_f32);

        assert_eq!(s.align_elements_by_id(&[10, 20], AlignMode::Top), 2);
        assert!((s.elements[0].y - 100.0_f32).abs() < 0.01_f32);
        assert!((s.elements[1].y - 100.0_f32).abs() < 0.01_f32);

        assert_eq!(s.align_elements_by_id(&[10, 30], AlignMode::Bottom), 2);
        // bottom = 220 + 80 = 300 -> el 10 y = 260, el 30 y = 220
        assert!((s.elements[0].y - 260.0_f32).abs() < 0.01_f32);
        assert!((s.elements[2].y - 220.0_f32).abs() < 0.01_f32);

        // Single element CenterH / MiddleV snaps to 960x540 canvas center.
        assert_eq!(s.align_elements_by_id(&[10], AlignMode::CenterH), 1);
        assert!((s.elements[0].x + s.elements[0].w * 0.5_f32 - 480.0_f32).abs() < 0.01_f32);
        assert_eq!(s.align_elements_by_id(&[10], AlignMode::MiddleV), 1);
        assert!((s.elements[0].y + s.elements[0].h * 0.5_f32 - 270.0_f32).abs() < 0.01_f32);
    }

    #[test]
    fn slide_master_layout_presets_and_json_backwards_compat() {
        let mut deck = Presentation::new("Master Deck");
        let mut master = SlideMaster::midnight();
        master.header_text = "ACME Confidential".into();
        master.footer_text = "Q4 Strategy".into();
        master.show_slide_number = true;
        deck.master = Some(master.clone());

        deck.apply_master_to_all();
        assert_eq!(deck.slides[0].background_override, Some(master.background));
        let chrome_count = deck.slides[0]
            .elements
            .iter()
            .filter(|e| e.group_id == Some(MASTER_CHROME_GROUP_ID))
            .count();
        assert_eq!(chrome_count, 3);

        // Re-applying master must be idempotent.
        deck.apply_master_to_slide(0);
        let chrome_count_after = deck.slides[0]
            .elements
            .iter()
            .filter(|e| e.group_id == Some(MASTER_CHROME_GROUP_ID))
            .count();
        assert_eq!(chrome_count_after, 3);

        // Layout presets map cleanly and populate expected placeholders.
        for preset in LayoutPreset::ALL {
            let idx = deck.add_slide_with_preset(preset);
            assert_eq!(deck.slides[idx].layout, preset.to_slide_layout());
        }
        let two_content_idx = 2 + 2; // Title(2), TitleAndContent(3), TwoContent(4)
        assert_eq!(deck.slides[two_content_idx].elements.len(), 2);
        let comparison_idx = 2 + 5; // Comparison(7)
        assert_eq!(deck.slides[comparison_idx].elements.len(), 4);

        // Backwards compatibility: deserialize legacy JSON without new fields.
        let mut val = serde_json::to_value(&deck).unwrap();
        let obj = val.as_object_mut().unwrap();
        obj.remove("master");
        for slide_val in obj.get_mut("slides").unwrap().as_array_mut().unwrap() {
            let sobj = slide_val.as_object_mut().unwrap();
            sobj.remove("transition_duration_ms");
            sobj.remove("animations");
            sobj.remove("element_rotations");
        }
        let restored: Presentation = serde_json::from_value(val).unwrap();
        assert!(restored.master.is_none());
        assert_eq!(
            restored.slides[0].transition_duration_ms,
            DEFAULT_TRANSITION_DURATION_MS
        );
        assert!(restored.slides[0].animations.is_empty());
        assert!(restored.slides[0].element_rotations.is_empty());
    }

    #[test]
    fn animation_timeline_eval_midpoint_and_clamping() {
        let mut s = Slide::new("Timeline", SlideLayout::Blank);
        s.set_slide_transition(SlideTransition::new(TransitionKind::Zoom, 500));
        assert_eq!(s.slide_transition().kind, TransitionKind::Zoom);
        assert_eq!(s.slide_transition().duration_ms, 500);

        let a1 = ElementAnimation::new(2, AnimationKind::FlyInLeft, 2, 200, 400);
        let a2 = ElementAnimation::new(1, AnimationKind::FadeIn, 1, 100, 400);
        let a3 = ElementAnimation::new(3, AnimationKind::Pulse, 1, 100, 400);
        s.animations = vec![a1.clone(), a2.clone(), a3.clone()];
        let sorted = s.sorted_animations();
        assert_eq!(sorted[0].element_id, 1);
        assert_eq!(sorted[1].element_id, 3);
        assert_eq!(sorted[2].element_id, 2);

        // Before delay: clamped to initial state.
        let (alpha0, dx0, dy0, sc0) = eval_animation_progress(&a1, 0);
        assert!((alpha0 - 0.0_f32).abs() < 1e-4_f32);
        assert!((dx0 - (-120.0_f32)).abs() < 1e-4_f32);
        assert!((dy0 - 0.0_f32).abs() < 1e-4_f32);
        assert!((sc0 - 1.0_f32).abs() < 1e-4_f32);

        // Midpoint of a1 (delay=200, dur=400 -> t=0.5, eased=0.875).
        let (alpha_mid, dx_mid, _, _) = eval_animation_progress(&a1, 400);
        assert!((alpha_mid - 0.875_f32).abs() < 1e-3_f32);
        assert!((dx_mid - (-15.0_f32)).abs() < 0.05_f32);

        // After end: clamped to resting state.
        let (alpha_end, dx_end, dy_end, sc_end) = eval_animation_progress(&a1, 9999);
        assert!((alpha_end - 1.0_f32).abs() < 1e-4_f32);
        assert!(dx_end.abs() < 1e-4_f32);
        assert!(dy_end.abs() < 1e-4_f32);
        assert!((sc_end - 1.0_f32).abs() < 1e-4_f32);

        // Pulse peaks at midpoint (1.12) and returns to 1.0 at start/end.
        assert!((eval_animation_progress(&a3, 100).3 - 1.0_f32).abs() < 1e-4_f32);
        assert!((eval_animation_progress(&a3, 300).3 - 1.12_f32).abs() < 1e-3_f32);
        assert!((eval_animation_progress(&a3, 500).3 - 1.0_f32).abs() < 1e-4_f32);
    }

    #[test]
    fn rotation_svg_transform_aspect_resize_and_find_replace() {
        let mut s = Slide::new("Alpha Overview", SlideLayout::TitleAndContent);
        s.subtitle = "alpha launch plan".into();
        s.bullets = vec!["Deploy ALPHA nodes".into()];
        s.notes = "Mention alpha milestone twice: alpha!".into();
        s.table = Some(vec![vec!["Phase".into(), "alpha".into()]]);

        let mut el = mk_el(42, 100.0, 100.0, 200.0, 100.0, ShapeKind::Rectangle);
        el.text = "Alpha Box".into();
        resize_preserving_aspect(&mut el, 300.0, 0.0, true);
        assert!((el.w - 300.0_f32).abs() < 0.01_f32);
        assert!((el.h - 150.0_f32).abs() < 0.01_f32);

        s.elements.push(el.clone());
        s.set_element_rotation(42, 90.0);
        let corners = rotated_bounding_corners(&el, 90.0);
        // Center is (250, 175); rotating TL(100,100) by +90 deg gives (325, 25).
        assert!((corners[0].0 - 325.0_f32).abs() < 0.1_f32);
        assert!((corners[0].1 - 25.0_f32).abs() < 0.1_f32);
        let aabb = rotated_aabb(&el, 90.0);
        assert!((aabb.w - 150.0_f32).abs() < 0.1_f32);
        assert!((aabb.h - 300.0_f32).abs() < 0.1_f32);

        let svg = s.to_svg(&DeckTheme::vellum_light());
        assert!(svg.contains("transform=\"rotate(90.0 250.0 175.0)\""));
        assert!(svg.contains("</g>"));

        let mut deck = Presentation::new("Search Test");
        deck.slides = vec![s];
        let found = deck.find_text("alpha", false);
        assert_eq!(found.len(), 6);
        let summary = deck.replace_text("alpha", "Beta", false);
        assert_eq!(summary.slides_affected, 1);
        assert_eq!(summary.total_replacements, 7);
        assert_eq!(deck.slides[0].title, "Beta Overview");
        assert_eq!(deck.slides[0].notes, "Mention Beta milestone twice: Beta!");
        assert_eq!(deck.slides[0].table.as_ref().unwrap()[0][1], "Beta");
        assert!(deck.find_text("alpha", false).is_empty());
    }

    #[test]
    fn large_deck_100_slides_find_replace_and_export_stress() {
        let mut deck = Presentation::new("Stress Deck");
        deck.slides.clear();
        for i in 0..100 {
            let mut s = Slide::new(format!("Slide {i}: Legacy"), SlideLayout::TitleAndContent);
            s.bullets = vec![format!("Legacy bullet {i}"), "Keep intact".into()];
            s.notes = format!("Legacy note {i}");
            let el = mk_el(
                i as u64 + 1,
                80.0,
                260.0,
                140.0,
                50.0,
                ShapeKind::RoundedRect,
            );
            s.elements.push(el);
            s.set_element_rotation(i as u64 + 1, (i % 45) as f32);
            deck.slides.push(s);
        }

        let summary = deck.replace_text("Legacy", "Modern", true);
        assert_eq!(summary.slides_affected, 100);
        assert_eq!(summary.total_replacements, 300);

        let svg0 = deck.slides[10].to_svg(&deck.theme);
        assert!(svg0.contains("Modern"));
        assert!(svg0.contains("transform=\"rotate("));

        let pdf = deck.to_pdf();
        assert_eq!(pdf.pages.len(), 100);
        let bytes = pdf.to_bytes().unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4"));
    }
}
