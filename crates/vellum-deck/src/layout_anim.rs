//! Layout arrangement helpers, slide masters & layout presets, transitions &
//! animation timeline evaluation, rotation/aspect-preserving resize, and
//! deck-wide find & replace.

use crate::{
    MIN_ELEMENT_H, MIN_ELEMENT_W, SAFE_BOTTOM_Y, SAFE_MARGIN_X, SAFE_RIGHT_X, SAFE_TOP_Y,
    SLIDE_HEIGHT, SLIDE_WIDTH, ShapeKind, Slide, SlideElement, SlideLayout, SlideRect,
    TransitionKind, contrasting_text_color,
};
use serde::{Deserialize, Serialize};
use vellum_core::ColorRgba;

/// Default slide transition duration in milliseconds.
pub const DEFAULT_TRANSITION_DURATION_MS: u32 = 350;

/// Sentinel group ID used for elements stamped by [`apply_master_to_slide`] so
/// re-applying a master replaces previous master chrome idempotently.
pub const MASTER_CHROME_GROUP_ID: u64 = u64::MAX - 1024;

pub(crate) fn default_transition_duration_ms() -> u32 {
    DEFAULT_TRANSITION_DURATION_MS
}

// ---------------------------------------------------------------------------
// 1. Align & Distribute Helpers
// ---------------------------------------------------------------------------

/// Alignment modes in canonical `960x540` slide canvas coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlignMode {
    Left,
    CenterH,
    Right,
    Top,
    MiddleV,
    Bottom,
}

/// Distribution modes in canonical `960x540` slide canvas coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DistributeMode {
    Horizontal,
    Vertical,
}

fn resolve_element_indices_by_id(elements: &[SlideElement], ids: &[u64]) -> Vec<usize> {
    let mut out = Vec::new();
    for (idx, el) in elements.iter().enumerate() {
        if ids.contains(&el.id) {
            out.push(idx);
        }
    }
    out
}

/// Aligns the elements matching `ids` in canonical `960x540` canvas space.
///
/// When a single element matches, it aligns to the slide safe zone / center.
/// When two or more elements match, they align to their shared bounding box.
/// Returns the number of elements aligned.
pub fn align_elements(elements: &mut [SlideElement], ids: &[u64], mode: AlignMode) -> usize {
    let target = resolve_element_indices_by_id(elements, ids);
    if target.is_empty() {
        return 0;
    }

    let single = target.len() == 1;
    match mode {
        AlignMode::Left => {
            let left = if single {
                SAFE_MARGIN_X
            } else {
                target
                    .iter()
                    .map(|&i| elements[i].x)
                    .fold(f32::INFINITY, f32::min)
            };
            for &i in &target {
                elements[i].x = left;
            }
        }
        AlignMode::CenterH => {
            let center_x = if single {
                SLIDE_WIDTH * 0.5
            } else {
                let min_x = target
                    .iter()
                    .map(|&i| elements[i].x)
                    .fold(f32::INFINITY, f32::min);
                let max_x = target
                    .iter()
                    .map(|&i| elements[i].x + elements[i].w)
                    .fold(f32::NEG_INFINITY, f32::max);
                (min_x + max_x) * 0.5
            };
            for &i in &target {
                elements[i].x = center_x - elements[i].w * 0.5;
            }
        }
        AlignMode::Right => {
            let right = if single {
                SAFE_RIGHT_X
            } else {
                target
                    .iter()
                    .map(|&i| elements[i].x + elements[i].w)
                    .fold(f32::NEG_INFINITY, f32::max)
            };
            for &i in &target {
                elements[i].x = right - elements[i].w;
            }
        }
        AlignMode::Top => {
            let top = if single {
                SAFE_TOP_Y
            } else {
                target
                    .iter()
                    .map(|&i| elements[i].y)
                    .fold(f32::INFINITY, f32::min)
            };
            for &i in &target {
                elements[i].y = top;
            }
        }
        AlignMode::MiddleV => {
            let mid_y = if single {
                SLIDE_HEIGHT * 0.5
            } else {
                let min_y = target
                    .iter()
                    .map(|&i| elements[i].y)
                    .fold(f32::INFINITY, f32::min);
                let max_y = target
                    .iter()
                    .map(|&i| elements[i].y + elements[i].h)
                    .fold(f32::NEG_INFINITY, f32::max);
                (min_y + max_y) * 0.5
            };
            for &i in &target {
                elements[i].y = mid_y - elements[i].h * 0.5;
            }
        }
        AlignMode::Bottom => {
            let bottom = if single {
                SAFE_BOTTOM_Y
            } else {
                target
                    .iter()
                    .map(|&i| elements[i].y + elements[i].h)
                    .fold(f32::NEG_INFINITY, f32::max)
            };
            for &i in &target {
                elements[i].y = bottom - elements[i].h;
            }
        }
    }

    target.len()
}

/// Distributes the elements matching `ids` with equal gaps between outer
/// bounds along the requested axis.
///
/// Requires at least 3 matching elements; otherwise performs no changes and
/// returns `0`.
pub fn distribute_elements(
    elements: &mut [SlideElement],
    ids: &[u64],
    mode: DistributeMode,
) -> usize {
    let mut target = resolve_element_indices_by_id(elements, ids);
    if target.len() < 3 {
        return 0;
    }

    match mode {
        DistributeMode::Horizontal => {
            target.sort_by(|&a, &b| {
                elements[a]
                    .x
                    .total_cmp(&elements[b].x)
                    .then_with(|| elements[a].id.cmp(&elements[b].id))
                    .then_with(|| a.cmp(&b))
            });
            let start_x = elements[target[0]].x;
            let end_x = target
                .iter()
                .map(|&i| elements[i].x + elements[i].w)
                .fold(f32::NEG_INFINITY, f32::max);
            let total_w: f32 = target.iter().map(|&i| elements[i].w).sum();
            let gap = (end_x - start_x - total_w) / (target.len() - 1) as f32;
            let mut cursor = start_x;
            for &i in &target {
                elements[i].x = cursor;
                cursor += elements[i].w + gap;
            }
        }
        DistributeMode::Vertical => {
            target.sort_by(|&a, &b| {
                elements[a]
                    .y
                    .total_cmp(&elements[b].y)
                    .then_with(|| elements[a].id.cmp(&elements[b].id))
                    .then_with(|| a.cmp(&b))
            });
            let start_y = elements[target[0]].y;
            let end_y = target
                .iter()
                .map(|&i| elements[i].y + elements[i].h)
                .fold(f32::NEG_INFINITY, f32::max);
            let total_h: f32 = target.iter().map(|&i| elements[i].h).sum();
            let gap = (end_y - start_y - total_h) / (target.len() - 1) as f32;
            let mut cursor = start_y;
            for &i in &target {
                elements[i].y = cursor;
                cursor += elements[i].h + gap;
            }
        }
    }

    target.len()
}

// ---------------------------------------------------------------------------
// 2. Slide Master & Layout Templates
// ---------------------------------------------------------------------------

/// Reusable slide master styling applied across slides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlideMaster {
    pub name: String,
    pub background: ColorRgba,
    #[serde(default)]
    pub background_gradient_end: Option<ColorRgba>,
    #[serde(default)]
    pub header_text: String,
    #[serde(default)]
    pub footer_text: String,
    #[serde(default)]
    pub show_slide_number: bool,
    pub accent: ColorRgba,
    pub font_family: String,
}

impl Default for SlideMaster {
    fn default() -> Self {
        Self {
            name: "Default Master".into(),
            background: ColorRgba::WHITE,
            background_gradient_end: None,
            header_text: String::new(),
            footer_text: String::new(),
            show_slide_number: true,
            accent: ColorRgba::ACCENT_TEAL,
            font_family: "sans-serif".into(),
        }
    }
}

impl SlideMaster {
    /// Dark slate corporate master with subtle gradient hint.
    pub fn midnight() -> Self {
        Self {
            name: "Midnight Master".into(),
            background: ColorRgba::rgb(15, 23, 42),
            background_gradient_end: Some(ColorRgba::rgb(30, 41, 59)),
            header_text: String::new(),
            footer_text: String::new(),
            show_slide_number: true,
            accent: ColorRgba::rgb(56, 189, 248),
            font_family: "sans-serif".into(),
        }
    }

    /// Warm amber editorial master.
    pub fn amber_studio() -> Self {
        Self {
            name: "Amber Studio Master".into(),
            background: ColorRgba::rgb(255, 251, 235),
            background_gradient_end: Some(ColorRgba::rgb(254, 243, 199)),
            header_text: String::new(),
            footer_text: String::new(),
            show_slide_number: true,
            accent: ColorRgba::ACCENT_AMBER,
            font_family: "sans-serif".into(),
        }
    }
}

/// High-level layout templates matching desktop presentation apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutPreset {
    Title,
    TitleAndContent,
    TwoContent,
    SectionHeader,
    Blank,
    Comparison,
}

impl LayoutPreset {
    pub const ALL: [Self; 6] = [
        Self::Title,
        Self::TitleAndContent,
        Self::TwoContent,
        Self::SectionHeader,
        Self::Blank,
        Self::Comparison,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::TitleAndContent => "Title & Content",
            Self::TwoContent => "Two Content",
            Self::SectionHeader => "Section Header",
            Self::Blank => "Blank",
            Self::Comparison => "Comparison",
        }
    }

    /// Maps this preset onto the core [`SlideLayout`] used by renderers.
    pub fn to_slide_layout(self) -> SlideLayout {
        match self {
            Self::Title => SlideLayout::Title,
            Self::TitleAndContent => SlideLayout::TitleAndContent,
            Self::TwoContent | Self::Comparison => SlideLayout::TwoColumn,
            Self::SectionHeader => SlideLayout::SectionHeader,
            Self::Blank => SlideLayout::Blank,
        }
    }
}

/// Applies a [`SlideMaster`] to a slide, updating its background override and
/// idempotently replacing master header/footer/slide-number chrome elements.
pub fn apply_master_to_slide(
    master: &SlideMaster,
    slide: &mut Slide,
    slide_number: usize,
    total_slides: usize,
) {
    slide.background_override = Some(master.background);

    // Remove previously stamped master chrome elements and their rotations/animations.
    let removed_ids: Vec<u64> = slide
        .elements
        .iter()
        .filter(|el| el.group_id == Some(MASTER_CHROME_GROUP_ID))
        .map(|el| el.id)
        .collect();
    if !removed_ids.is_empty() {
        slide
            .elements
            .retain(|el| el.group_id != Some(MASTER_CHROME_GROUP_ID));
        for id in &removed_ids {
            slide.element_rotations.remove(id);
        }
        slide
            .animations
            .retain(|a| !removed_ids.contains(&a.element_id));
    }

    let ink = contrasting_text_color(master.background, ColorRgba::rgb(71, 85, 105));
    let transparent = master.background;

    if !master.header_text.trim().is_empty() {
        slide.elements.push(SlideElement {
            id: vellum_core::next_id(),
            x: SAFE_MARGIN_X,
            y: 16.0,
            w: 420.0,
            h: 24.0,
            text: master.header_text.clone(),
            shape: ShapeKind::Rectangle,
            fill: transparent,
            stroke: transparent,
            text_color: ink,
            font_size: 11.0,
            group_id: Some(MASTER_CHROME_GROUP_ID),
        });
    }

    if !master.footer_text.trim().is_empty() {
        slide.elements.push(SlideElement {
            id: vellum_core::next_id(),
            x: SAFE_MARGIN_X,
            y: SLIDE_HEIGHT - 36.0,
            w: 520.0,
            h: 24.0,
            text: master.footer_text.clone(),
            shape: ShapeKind::Rectangle,
            fill: transparent,
            stroke: transparent,
            text_color: ink,
            font_size: 11.0,
            group_id: Some(MASTER_CHROME_GROUP_ID),
        });
    }

    if master.show_slide_number {
        slide.elements.push(SlideElement {
            id: vellum_core::next_id(),
            x: SAFE_RIGHT_X - 96.0,
            y: SLIDE_HEIGHT - 36.0,
            w: 96.0,
            h: 24.0,
            text: format!("{slide_number} / {total_slides}"),
            shape: ShapeKind::Rectangle,
            fill: transparent,
            stroke: transparent,
            text_color: ink,
            font_size: 11.0,
            group_id: Some(MASTER_CHROME_GROUP_ID),
        });
    }
}

/// Applies a [`LayoutPreset`] to a slide, configuring its layout and adding
/// clean starter placeholder shapes styled from `master`.
pub fn apply_layout_preset(slide: &mut Slide, preset: LayoutPreset, master: &SlideMaster) {
    slide.layout = preset.to_slide_layout();
    slide.background_override = Some(master.background);

    let panel_fill = if crate::relative_luminance(master.background) < 0.45 {
        ColorRgba::rgb(30, 41, 59)
    } else {
        ColorRgba::rgb(248, 250, 252)
    };
    let ink = contrasting_text_color(panel_fill, ColorRgba::rgb(15, 23, 42));
    let header_ink = contrasting_text_color(master.accent, ColorRgba::WHITE);

    let mk_panel = |x: f32, y: f32, w: f32, h: f32, text: &str| SlideElement {
        id: vellum_core::next_id(),
        x,
        y,
        w,
        h,
        text: text.into(),
        shape: ShapeKind::RoundedRect,
        fill: panel_fill,
        stroke: master.accent,
        text_color: ink,
        font_size: 14.0,
        group_id: None,
    };

    match preset {
        LayoutPreset::Title => {
            if slide.subtitle.trim().is_empty() {
                slide.subtitle = "Subtitle goes here".into();
            }
        }
        LayoutPreset::TitleAndContent => {
            if slide.bullets.is_empty() {
                slide.bullets.push("Add your key point here".into());
            }
        }
        LayoutPreset::TwoContent => {
            let col_w = 400.0_f32;
            let gap = 32.0_f32;
            slide
                .elements
                .push(mk_panel(SAFE_MARGIN_X, 144.0, col_w, 300.0, "Left Content"));
            slide.elements.push(mk_panel(
                SAFE_MARGIN_X + col_w + gap,
                144.0,
                col_w,
                300.0,
                "Right Content",
            ));
        }
        LayoutPreset::SectionHeader => {
            if slide.subtitle.trim().is_empty() {
                slide.subtitle = "Section overview".into();
            }
        }
        LayoutPreset::Blank => {}
        LayoutPreset::Comparison => {
            let col_w = 400.0_f32;
            let gap = 32.0_f32;
            let rx = SAFE_MARGIN_X + col_w + gap;
            slide.elements.push(SlideElement {
                id: vellum_core::next_id(),
                x: SAFE_MARGIN_X,
                y: 128.0,
                w: col_w,
                h: 40.0,
                text: "Option A".into(),
                shape: ShapeKind::RoundedRect,
                fill: master.accent,
                stroke: master.accent,
                text_color: header_ink,
                font_size: 15.0,
                group_id: None,
            });
            slide.elements.push(SlideElement {
                id: vellum_core::next_id(),
                x: rx,
                y: 128.0,
                w: col_w,
                h: 40.0,
                text: "Option B".into(),
                shape: ShapeKind::RoundedRect,
                fill: master.accent,
                stroke: master.accent,
                text_color: header_ink,
                font_size: 15.0,
                group_id: None,
            });
            slide
                .elements
                .push(mk_panel(SAFE_MARGIN_X, 180.0, col_w, 264.0, "Details A"));
            slide
                .elements
                .push(mk_panel(rx, 180.0, col_w, 264.0, "Details B"));
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Transitions & Animation Timeline
// ---------------------------------------------------------------------------

/// Slide transition configuration pairing kind with duration in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlideTransition {
    pub kind: TransitionKind,
    pub duration_ms: u32,
}

impl Default for SlideTransition {
    fn default() -> Self {
        Self {
            kind: TransitionKind::Fade,
            duration_ms: DEFAULT_TRANSITION_DURATION_MS,
        }
    }
}

impl SlideTransition {
    pub fn new(kind: TransitionKind, duration_ms: u32) -> Self {
        Self { kind, duration_ms }
    }

    pub fn none() -> Self {
        Self {
            kind: TransitionKind::None,
            duration_ms: 0,
        }
    }
}

/// Element animation preset kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnimationKind {
    FadeIn,
    FlyInLeft,
    FlyInBottom,
    ZoomIn,
    Pulse,
}

impl AnimationKind {
    pub const ALL: [Self; 5] = [
        Self::FadeIn,
        Self::FlyInLeft,
        Self::FlyInBottom,
        Self::ZoomIn,
        Self::Pulse,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::FadeIn => "Fade In",
            Self::FlyInLeft => "Fly In Left",
            Self::FlyInBottom => "Fly In Bottom",
            Self::ZoomIn => "Zoom In",
            Self::Pulse => "Pulse",
        }
    }
}

/// Timeline entry describing an animation attached to a single element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementAnimation {
    pub element_id: u64,
    pub kind: AnimationKind,
    pub order: u32,
    pub delay_ms: u32,
    pub duration_ms: u32,
}

impl ElementAnimation {
    pub fn new(
        element_id: u64,
        kind: AnimationKind,
        order: u32,
        delay_ms: u32,
        duration_ms: u32,
    ) -> Self {
        Self {
            element_id,
            kind,
            order,
            delay_ms,
            duration_ms,
        }
    }

    /// End timestamp of this animation relative to slide start.
    pub fn total_end_ms(&self) -> u32 {
        self.delay_ms.saturating_add(self.duration_ms)
    }
}

/// Deterministically sorts an animation timeline by `(order, delay_ms, element_id)`.
pub fn sort_animation_timeline(anims: &mut [ElementAnimation]) {
    anims.sort_by_key(|a| (a.order, a.delay_ms, a.element_id));
}

/// Evaluates an element animation at `elapsed_ms`, returning
/// `(alpha, dx, dy, scale)` with strict clamping outside `[delay_ms, delay_ms + duration_ms]`.
pub fn eval_animation_progress(anim: &ElementAnimation, elapsed_ms: u32) -> (f32, f32, f32, f32) {
    if elapsed_ms < anim.delay_ms {
        return match anim.kind {
            AnimationKind::FadeIn => (0.0_f32, 0.0_f32, 0.0_f32, 1.0_f32),
            AnimationKind::FlyInLeft => (0.0_f32, -120.0_f32, 0.0_f32, 1.0_f32),
            AnimationKind::FlyInBottom => (0.0_f32, 0.0_f32, 80.0_f32, 1.0_f32),
            AnimationKind::ZoomIn => (0.0_f32, 0.0_f32, 0.0_f32, 0.25_f32),
            AnimationKind::Pulse => (1.0_f32, 0.0_f32, 0.0_f32, 1.0_f32),
        };
    }

    let local = elapsed_ms - anim.delay_ms;
    if anim.duration_ms == 0 || local >= anim.duration_ms {
        return (1.0_f32, 0.0_f32, 0.0_f32, 1.0_f32);
    }

    let t = (local as f32 / anim.duration_ms as f32).clamp(0.0_f32, 1.0_f32);
    let eased = 1.0_f32 - (1.0_f32 - t).powi(3);

    match anim.kind {
        AnimationKind::FadeIn => (eased, 0.0_f32, 0.0_f32, 1.0_f32),
        AnimationKind::FlyInLeft => (eased, -120.0_f32 * (1.0_f32 - eased), 0.0_f32, 1.0_f32),
        AnimationKind::FlyInBottom => (eased, 0.0_f32, 80.0_f32 * (1.0_f32 - eased), 1.0_f32),
        AnimationKind::ZoomIn => (eased, 0.0_f32, 0.0_f32, 0.25_f32 + 0.75_f32 * eased),
        AnimationKind::Pulse => {
            let s = 1.0_f32 + 0.12_f32 * (t * std::f32::consts::PI).sin();
            (1.0_f32, 0.0_f32, 0.0_f32, s)
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Rotation & Aspect-Preserving Resize
// ---------------------------------------------------------------------------

/// Normalizes an angle in degrees to `(-180.0, 180.0]`. Non-finite inputs return `0.0`.
pub fn normalize_rotation_deg(deg: f32) -> f32 {
    if !deg.is_finite() {
        return 0.0_f32;
    }
    let mut r = deg % 360.0_f32;
    if r > 180.0_f32 {
        r -= 360.0_f32;
    } else if r <= -180.0_f32 {
        r += 360.0_f32;
    }
    if r.abs() < 1e-6_f32 { 0.0_f32 } else { r }
}

/// Rotates point `(px, py)` around pivot `(cx, cy)` by `deg` degrees clockwise
/// in screen coordinates (matching SVG `rotate(deg cx cy)`).
pub fn rotate_point(px: f32, py: f32, cx: f32, cy: f32, deg: f32) -> (f32, f32) {
    let rad = deg.to_radians();
    let (sin, cos) = rad.sin_cos();
    let dx = px - cx;
    let dy = py - cy;
    (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
}

/// Returns the 4 bounding corners `[top_left, top_right, bottom_right, bottom_left]`
/// of `el` rotated around its center by `rotation_deg` degrees.
pub fn rotated_bounding_corners(el: &SlideElement, rotation_deg: f32) -> [(f32, f32); 4] {
    let cx = el.x + el.w * 0.5_f32;
    let cy = el.y + el.h * 0.5_f32;
    let deg = normalize_rotation_deg(rotation_deg);
    [
        rotate_point(el.x, el.y, cx, cy, deg),
        rotate_point(el.x + el.w, el.y, cx, cy, deg),
        rotate_point(el.x + el.w, el.y + el.h, cx, cy, deg),
        rotate_point(el.x, el.y + el.h, cx, cy, deg),
    ]
}

/// Returns the axis-aligned bounding box enclosing a rotated element.
pub fn rotated_aabb(el: &SlideElement, rotation_deg: f32) -> SlideRect {
    let corners = rotated_bounding_corners(el, rotation_deg);
    let min_x = corners.iter().map(|c| c.0).fold(f32::INFINITY, f32::min);
    let max_x = corners
        .iter()
        .map(|c| c.0)
        .fold(f32::NEG_INFINITY, f32::max);
    let min_y = corners.iter().map(|c| c.1).fold(f32::INFINITY, f32::min);
    let max_y = corners
        .iter()
        .map(|c| c.1)
        .fold(f32::NEG_INFINITY, f32::max);
    SlideRect {
        x: min_x,
        y: min_y,
        w: max_x - min_x,
        h: max_y - min_y,
    }
}

/// Returns an SVG `transform` attribute value (`"rotate(deg cx cy)"`) when
/// `rotation_deg` is meaningfully non-zero.
pub fn svg_rotate_transform(el: &SlideElement, rotation_deg: f32) -> Option<String> {
    let deg = normalize_rotation_deg(rotation_deg);
    if deg.abs() < 1e-4_f32 {
        None
    } else {
        let cx = el.x + el.w * 0.5_f32;
        let cy = el.y + el.h * 0.5_f32;
        Some(format!("rotate({deg:.1} {cx:.1} {cy:.1})"))
    }
}

/// Resizes `el` while preserving its current `w / h` aspect ratio.
///
/// When `drive_by_width` is `true`, `new_w` drives the new height; otherwise
/// `new_h` drives the new width. Dimensions are clamped to minimum element size.
pub fn resize_preserving_aspect(
    el: &mut SlideElement,
    new_w: f32,
    new_h: f32,
    drive_by_width: bool,
) {
    let aspect = (el.w.max(1.0_f32)) / (el.h.max(1.0_f32));
    if drive_by_width {
        let w = new_w.max(MIN_ELEMENT_W);
        let h = (w / aspect).max(MIN_ELEMENT_H);
        el.w = w;
        el.h = h;
    } else {
        let h = new_h.max(MIN_ELEMENT_H);
        let w = (h * aspect).max(MIN_ELEMENT_W);
        el.w = w;
        el.h = h;
    }
}

// ---------------------------------------------------------------------------
// 5. Find & Replace across all slides
// ---------------------------------------------------------------------------

/// Location within a slide where a text match occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatchLocation {
    Title,
    Subtitle,
    Bullet(usize),
    Element(u64),
    TableCell { row: usize, col: usize },
    Notes,
}

/// Match record returned by [`find_in_deck`] and [`replace_in_deck`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindMatch {
    pub slide_index: usize,
    pub location: MatchLocation,
    pub count: usize,
}

/// Summary returned by [`replace_in_deck`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReplaceSummary {
    pub total_replacements: usize,
    pub slides_affected: usize,
    pub matches: Vec<FindMatch>,
}

fn count_matches(haystack: &str, needle: &str, case_sensitive: bool) -> usize {
    if needle.is_empty() || haystack.is_empty() {
        return 0;
    }
    if case_sensitive {
        haystack.matches(needle).count()
    } else {
        let h_lower = haystack.to_lowercase();
        let n_lower = needle.to_lowercase();
        h_lower.matches(&n_lower).count()
    }
}

fn replace_all_text(
    haystack: &str,
    needle: &str,
    replacement: &str,
    case_sensitive: bool,
) -> (String, usize) {
    if needle.is_empty() || haystack.is_empty() {
        return (haystack.to_string(), 0);
    }
    if case_sensitive {
        let count = haystack.matches(needle).count();
        if count == 0 {
            return (haystack.to_string(), 0);
        }
        return (haystack.replace(needle, replacement), count);
    }

    // Unicode-safe case-insensitive scan operating on character boundaries.
    let needle_lower: Vec<char> = needle.to_lowercase().chars().collect();
    let needle_len = needle_lower.len();
    if needle_len == 0 {
        return (haystack.to_string(), 0);
    }

    let orig_chars: Vec<(usize, char)> = haystack.char_indices().collect();
    let mut lower_chars: Vec<char> = Vec::with_capacity(orig_chars.len());
    let mut lower_to_orig: Vec<usize> = Vec::with_capacity(orig_chars.len());
    for (orig_idx, &(_, ch)) in orig_chars.iter().enumerate() {
        for lc in ch.to_lowercase() {
            lower_chars.push(lc);
            lower_to_orig.push(orig_idx);
        }
    }

    let mut out = String::with_capacity(haystack.len());
    let mut count = 0usize;
    let mut li = 0usize;
    let mut last_orig_byte = 0usize;

    while li + needle_len <= lower_chars.len() {
        if lower_chars[li..li + needle_len] == needle_lower[..] {
            let start_orig_idx = lower_to_orig[li];
            let end_lower_idx = li + needle_len - 1;
            let end_orig_idx = lower_to_orig[end_lower_idx];
            let start_byte = orig_chars[start_orig_idx].0;
            let end_byte = start_byte
                + orig_chars[start_orig_idx..=end_orig_idx]
                    .iter()
                    .map(|&(_, ch)| ch.len_utf8())
                    .sum::<usize>();
            out.push_str(&haystack[last_orig_byte..start_byte]);
            out.push_str(replacement);
            last_orig_byte = end_byte;
            count += 1;
            li += needle_len;
        } else {
            li += 1;
        }
    }
    if count == 0 {
        return (haystack.to_string(), 0);
    }
    out.push_str(&haystack[last_orig_byte..]);
    (out, count)
}

/// Finds all occurrences of `query` across titles, subtitles, bullets, shapes,
/// table cells, and speaker notes in `slides`.
pub fn find_in_deck(slides: &[Slide], query: &str, case_sensitive: bool) -> Vec<FindMatch> {
    let mut matches = Vec::new();
    if query.is_empty() {
        return matches;
    }

    for (slide_index, slide) in slides.iter().enumerate() {
        let c = count_matches(&slide.title, query, case_sensitive);
        if c > 0 {
            matches.push(FindMatch {
                slide_index,
                location: MatchLocation::Title,
                count: c,
            });
        }
        let c = count_matches(&slide.subtitle, query, case_sensitive);
        if c > 0 {
            matches.push(FindMatch {
                slide_index,
                location: MatchLocation::Subtitle,
                count: c,
            });
        }
        for (bi, b) in slide.bullets.iter().enumerate() {
            let c = count_matches(b, query, case_sensitive);
            if c > 0 {
                matches.push(FindMatch {
                    slide_index,
                    location: MatchLocation::Bullet(bi),
                    count: c,
                });
            }
        }
        for el in &slide.elements {
            let c = count_matches(&el.text, query, case_sensitive);
            if c > 0 {
                matches.push(FindMatch {
                    slide_index,
                    location: MatchLocation::Element(el.id),
                    count: c,
                });
            }
        }
        if let Some(table) = &slide.table {
            for (ri, row) in table.iter().enumerate() {
                for (ci, cell) in row.iter().enumerate() {
                    let c = count_matches(cell, query, case_sensitive);
                    if c > 0 {
                        matches.push(FindMatch {
                            slide_index,
                            location: MatchLocation::TableCell { row: ri, col: ci },
                            count: c,
                        });
                    }
                }
            }
        }
        let c = count_matches(&slide.notes, query, case_sensitive);
        if c > 0 {
            matches.push(FindMatch {
                slide_index,
                location: MatchLocation::Notes,
                count: c,
            });
        }
    }

    matches
}

/// Replaces all occurrences of `query` with `replacement` across titles,
/// subtitles, bullets, shapes, table cells, and speaker notes in `slides`.
pub fn replace_in_deck(
    slides: &mut [Slide],
    query: &str,
    replacement: &str,
    case_sensitive: bool,
) -> ReplaceSummary {
    let mut summary = ReplaceSummary::default();
    if query.is_empty() {
        return summary;
    }

    for (slide_index, slide) in slides.iter_mut().enumerate() {
        let mut slide_hit = false;

        let (new_title, c) = replace_all_text(&slide.title, query, replacement, case_sensitive);
        if c > 0 {
            slide.title = new_title;
            summary.total_replacements += c;
            slide_hit = true;
            summary.matches.push(FindMatch {
                slide_index,
                location: MatchLocation::Title,
                count: c,
            });
        }

        let (new_sub, c) = replace_all_text(&slide.subtitle, query, replacement, case_sensitive);
        if c > 0 {
            slide.subtitle = new_sub;
            summary.total_replacements += c;
            slide_hit = true;
            summary.matches.push(FindMatch {
                slide_index,
                location: MatchLocation::Subtitle,
                count: c,
            });
        }

        for (bi, b) in slide.bullets.iter_mut().enumerate() {
            let (new_b, c) = replace_all_text(b, query, replacement, case_sensitive);
            if c > 0 {
                *b = new_b;
                summary.total_replacements += c;
                slide_hit = true;
                summary.matches.push(FindMatch {
                    slide_index,
                    location: MatchLocation::Bullet(bi),
                    count: c,
                });
            }
        }

        for el in &mut slide.elements {
            let (new_t, c) = replace_all_text(&el.text, query, replacement, case_sensitive);
            if c > 0 {
                el.text = new_t;
                summary.total_replacements += c;
                slide_hit = true;
                summary.matches.push(FindMatch {
                    slide_index,
                    location: MatchLocation::Element(el.id),
                    count: c,
                });
            }
        }

        if let Some(table) = &mut slide.table {
            for (ri, row) in table.iter_mut().enumerate() {
                for (ci, cell) in row.iter_mut().enumerate() {
                    let (new_c, c) = replace_all_text(cell, query, replacement, case_sensitive);
                    if c > 0 {
                        *cell = new_c;
                        summary.total_replacements += c;
                        slide_hit = true;
                        summary.matches.push(FindMatch {
                            slide_index,
                            location: MatchLocation::TableCell { row: ri, col: ci },
                            count: c,
                        });
                    }
                }
            }
        }

        let (new_notes, c) = replace_all_text(&slide.notes, query, replacement, case_sensitive);
        if c > 0 {
            slide.notes = new_notes;
            summary.total_replacements += c;
            slide_hit = true;
            summary.matches.push(FindMatch {
                slide_index,
                location: MatchLocation::Notes,
                count: c,
            });
        }

        if slide_hit {
            summary.slides_affected += 1;
        }
    }

    summary
}
