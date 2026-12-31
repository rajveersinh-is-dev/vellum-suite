//! Vellum Deck desktop operations: presenter console controller, canvas
//! alignment/distribution/rotation/master/find-replace bridges into
//! `vellum_deck_engine::layout_anim`, and animation preview timeline playback.

use vellum_deck_engine::{
    AlignMode, DistributeMode, ElementAnimation, FindMatch, LayoutPreset, Presentation,
    ReplaceSummary, Slide, SlideMaster, SlideTransition, align_elements, apply_layout_preset,
    apply_master_to_slide, distribute_elements, eval_animation_progress, find_in_deck,
    normalize_rotation_deg, replace_in_deck, resize_preserving_aspect, sort_animation_timeline,
};

// ---------------------------------------------------------------------------
// 1. Presenter Console Controller
// ---------------------------------------------------------------------------

/// Stateful controller for presenter console navigation, elapsed timer, and
/// speaker notes lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenterState {
    pub current_slide: usize,
    pub total_slides: usize,
    pub elapsed_ms: u64,
    pub paused: bool,
    pub show_notes: bool,
}

impl PresenterState {
    /// Creates a new presenter session starting on slide `0`.
    pub fn new(total_slides: usize) -> Self {
        Self {
            current_slide: 0,
            total_slides,
            elapsed_ms: 0,
            paused: false,
            show_notes: true,
        }
    }

    /// Updates `total_slides` and clamps `current_slide` into valid bounds.
    pub fn sync_total(&mut self, total_slides: usize) {
        self.total_slides = total_slides;
        if total_slides == 0 {
            self.current_slide = 0;
        } else if self.current_slide >= total_slides {
            self.current_slide = total_slides - 1;
        }
    }

    /// Returns the next slide index if one exists.
    pub fn next_slide_index(&self) -> Option<usize> {
        if self.current_slide + 1 < self.total_slides {
            Some(self.current_slide + 1)
        } else {
            None
        }
    }

    /// Advances to the next slide. Returns `true` if the slide changed.
    pub fn go_next(&mut self) -> bool {
        if let Some(next) = self.next_slide_index() {
            self.current_slide = next;
            true
        } else {
            false
        }
    }

    /// Moves to the previous slide. Returns `true` if the slide changed.
    pub fn go_prev(&mut self) -> bool {
        if self.current_slide > 0 {
            self.current_slide -= 1;
            true
        } else {
            false
        }
    }

    /// Jumps to `index` if it is within `0..total_slides`.
    pub fn jump_to(&mut self, index: usize) -> bool {
        if index < self.total_slides {
            self.current_slide = index;
            true
        } else {
            false
        }
    }

    /// Advances the presenter timer by `delta_ms` unless paused.
    pub fn advance_time(&mut self, delta_ms: u64) {
        if !self.paused {
            self.elapsed_ms = self.elapsed_ms.saturating_add(delta_ms);
        }
    }

    /// Pauses the presenter elapsed timer.
    pub fn pause(&mut self) {
        self.paused = true;
    }

    /// Resumes the presenter elapsed timer.
    pub fn resume(&mut self) {
        self.paused = false;
    }

    /// Toggles pause state and returns the new `paused` value.
    pub fn toggle_pause(&mut self) -> bool {
        self.paused = !self.paused;
        self.paused
    }

    /// Resets the elapsed timer back to zero without changing the current slide.
    pub fn reset_timer(&mut self) {
        self.elapsed_ms = 0;
    }

    /// Formats the elapsed timer strictly as `MM:SS`.
    pub fn format_elapsed(&self) -> String {
        let total_secs = self.elapsed_ms / 1000;
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        format!("{mins:02}:{secs:02}")
    }

    /// Looks up speaker notes for the current slide.
    pub fn speaker_notes<'a>(&self, slides: &'a [Slide]) -> &'a str {
        slides
            .get(self.current_slide)
            .map(|s| s.notes.as_str())
            .unwrap_or("")
    }

    /// Returns a reference to the next slide for presenter preview.
    pub fn next_slide<'a>(&self, slides: &'a [Slide]) -> Option<&'a Slide> {
        self.next_slide_index().and_then(|idx| slides.get(idx))
    }

    /// Returns presentation progress in `[0.0, 1.0]`.
    pub fn progress_fraction(&self) -> f32 {
        if self.total_slides == 0 {
            0.0
        } else {
            ((self.current_slide + 1) as f32 / self.total_slides as f32).clamp(0.0, 1.0)
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Canvas Alignment, Distribution, Rotation, Masters & Find/Replace Bridges
// ---------------------------------------------------------------------------

/// Resolves valid UI selection indices into stable engine element IDs.
pub fn selected_element_ids(slide: &Slide, selected_indices: &[usize]) -> Vec<u64> {
    let mut ids = Vec::with_capacity(selected_indices.len());
    for &idx in selected_indices {
        if let Some(el) = slide.elements.get(idx)
            && !ids.contains(&el.id)
        {
            ids.push(el.id);
        }
    }
    ids
}

/// Aligns selected canvas elements using `vellum_deck_engine::align_elements`.
pub fn align_selected(slide: &mut Slide, selected_indices: &[usize], mode: AlignMode) -> usize {
    let ids = selected_element_ids(slide, selected_indices);
    align_elements(&mut slide.elements, &ids, mode)
}

/// Distributes selected canvas elements using `vellum_deck_engine::distribute_elements`.
pub fn distribute_selected(
    slide: &mut Slide,
    selected_indices: &[usize],
    mode: DistributeMode,
) -> usize {
    let ids = selected_element_ids(slide, selected_indices);
    distribute_elements(&mut slide.elements, &ids, mode)
}

/// Rotates all selected elements by `delta_deg` degrees (normalized to `(-180, 180]`).
pub fn rotate_selected(slide: &mut Slide, selected_indices: &[usize], delta_deg: f32) -> usize {
    let ids = selected_element_ids(slide, selected_indices);
    for &id in &ids {
        let next = normalize_rotation_deg(slide.element_rotation(id) + delta_deg);
        slide.set_element_rotation(id, next);
    }
    ids.len()
}

/// Sets the rotation angle in degrees on all selected elements.
pub fn set_selected_rotation(slide: &mut Slide, selected_indices: &[usize], deg: f32) -> usize {
    let ids = selected_element_ids(slide, selected_indices);
    for &id in &ids {
        slide.set_element_rotation(id, deg);
    }
    ids.len()
}

/// Resizes an element by index while preserving its current aspect ratio.
pub fn resize_selected_preserving_aspect(
    slide: &mut Slide,
    index: usize,
    new_w: f32,
    new_h: f32,
    drive_by_width: bool,
) -> bool {
    if let Some(el) = slide.elements.get_mut(index) {
        resize_preserving_aspect(el, new_w, new_h, drive_by_width);
        true
    } else {
        false
    }
}

/// Applies a [`SlideMaster`] idempotently across every slide in `deck`.
pub fn apply_master_to_deck(deck: &mut Presentation, master: &SlideMaster) {
    let total = deck.slides.len();
    for (idx, slide) in deck.slides.iter_mut().enumerate() {
        apply_master_to_slide(master, slide, idx + 1, total);
    }
}

/// Applies a [`LayoutPreset`] to the active slide in `deck`.
pub fn apply_preset_to_active_slide(
    deck: &mut Presentation,
    preset: LayoutPreset,
    master: &SlideMaster,
) -> bool {
    if let Some(slide) = deck.slides.get_mut(deck.active_slide) {
        apply_layout_preset(slide, preset, master);
        true
    } else {
        false
    }
}

/// Updates the active slide's transition kind and duration.
pub fn set_active_slide_transition(deck: &mut Presentation, transition: SlideTransition) -> bool {
    if let Some(slide) = deck.slides.get_mut(deck.active_slide) {
        slide.set_slide_transition(transition);
        true
    } else {
        false
    }
}

/// Searches all slides, elements, tables, and speaker notes in `deck`.
pub fn search_deck(deck: &Presentation, query: &str, case_sensitive: bool) -> Vec<FindMatch> {
    find_in_deck(&deck.slides, query, case_sensitive)
}

/// Replaces all occurrences across every slide and speaker note in `deck`.
pub fn replace_all_in_deck(
    deck: &mut Presentation,
    query: &str,
    replacement: &str,
    case_sensitive: bool,
) -> ReplaceSummary {
    replace_in_deck(&mut deck.slides, query, replacement, case_sensitive)
}

// ---------------------------------------------------------------------------
// 3. Animation Preview Playback State
// ---------------------------------------------------------------------------

/// Resolved per-element animation transform for a given preview timestamp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ElementAnimTransform {
    pub alpha: f32,
    pub dx: f32,
    pub dy: f32,
    pub scale: f32,
}

impl Default for ElementAnimTransform {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            dx: 0.0,
            dy: 0.0,
            scale: 1.0,
        }
    }
}

/// Stateful timeline controller for previewing slide element animations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnimationPreviewState {
    pub playing: bool,
    pub elapsed_ms: u32,
    pub total_duration_ms: u32,
    pub loop_playback: bool,
}

impl Default for AnimationPreviewState {
    fn default() -> Self {
        Self::new()
    }
}

impl AnimationPreviewState {
    pub fn new() -> Self {
        Self {
            playing: false,
            elapsed_ms: 0,
            total_duration_ms: 0,
            loop_playback: false,
        }
    }

    /// Computes total timeline duration in milliseconds for `slide`.
    pub fn compute_total_duration_ms(slide: &Slide) -> u32 {
        slide
            .animations
            .iter()
            .map(ElementAnimation::total_end_ms)
            .max()
            .unwrap_or(0)
    }

    /// Starts (or restarts) playback for `slide`'s animation timeline.
    pub fn start(&mut self, slide: &Slide) {
        self.total_duration_ms = Self::compute_total_duration_ms(slide);
        self.elapsed_ms = 0;
        self.playing = self.total_duration_ms > 0;
    }

    /// Stops playback without resetting `elapsed_ms`.
    pub fn stop(&mut self) {
        self.playing = false;
    }

    /// Stops playback and resets `elapsed_ms` back to `0`.
    pub fn reset(&mut self) {
        self.playing = false;
        self.elapsed_ms = 0;
    }

    /// Advances playback by `delta_ms`. Returns `true` if still playing.
    pub fn advance(&mut self, delta_ms: u32) -> bool {
        if !self.playing {
            return false;
        }
        if self.total_duration_ms == 0 {
            self.playing = false;
            self.elapsed_ms = 0;
            return false;
        }
        let next = self.elapsed_ms.saturating_add(delta_ms);
        if next >= self.total_duration_ms {
            if self.loop_playback {
                self.elapsed_ms = next % self.total_duration_ms;
                true
            } else {
                self.elapsed_ms = self.total_duration_ms;
                self.playing = false;
                false
            }
        } else {
            self.elapsed_ms = next;
            true
        }
    }

    /// Evaluates the active transform for `element_id` at the current `elapsed_ms`.
    pub fn transform_for_element(&self, slide: &Slide, element_id: u64) -> ElementAnimTransform {
        let mut sorted = slide.animations.clone();
        sort_animation_timeline(&mut sorted);
        let matching: Vec<&ElementAnimation> = sorted
            .iter()
            .filter(|a| a.element_id == element_id)
            .collect();
        let Some(first) = matching.first() else {
            return ElementAnimTransform::default();
        };
        let chosen = matching
            .iter()
            .copied()
            .rev()
            .find(|a| self.elapsed_ms >= a.delay_ms)
            .unwrap_or(first);
        let (alpha, dx, dy, scale) = eval_animation_progress(chosen, self.elapsed_ms);
        ElementAnimTransform {
            alpha,
            dx,
            dy,
            scale,
        }
    }

    /// Returns all animations currently running at `self.elapsed_ms`.
    pub fn active_animations<'a>(&self, slide: &'a Slide) -> Vec<&'a ElementAnimation> {
        slide
            .animations
            .iter()
            .filter(|a| self.elapsed_ms >= a.delay_ms && self.elapsed_ms < a.total_end_ms())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vellum_core::ColorRgba;
    use vellum_deck_engine::{
        AnimationKind, MatchLocation, ShapeKind, SlideElement, SlideLayout, TransitionKind,
    };

    fn make_el(id: u64, x: f32, y: f32, w: f32, h: f32, text: &str) -> SlideElement {
        SlideElement {
            id,
            x,
            y,
            w,
            h,
            text: text.into(),
            shape: ShapeKind::Rectangle,
            fill: ColorRgba::WHITE,
            stroke: ColorRgba::BLACK,
            text_color: ColorRgba::BLACK,
            font_size: 14.0,
            group_id: None,
        }
    }

    #[test]
    fn presenter_state_navigation_and_bounds_clamping() {
        let mut p = PresenterState::new(3);
        assert_eq!(p.current_slide, 0);
        assert!(!p.go_prev());
        assert_eq!(p.next_slide_index(), Some(1));
        assert!(p.go_next());
        assert_eq!(p.current_slide, 1);
        assert!(p.jump_to(2));
        assert!(!p.go_next());
        assert_eq!(p.next_slide_index(), None);
        assert!(!p.jump_to(99));
        assert!((p.progress_fraction() - 1.0).abs() < 1e-4);

        p.sync_total(2);
        assert_eq!(p.current_slide, 1);
        p.sync_total(0);
        assert_eq!(p.current_slide, 0);
        assert_eq!(p.progress_fraction(), 0.0);
    }

    #[test]
    fn presenter_state_timer_pause_resume_and_mm_ss_formatting() {
        let mut p = PresenterState::new(2);
        assert_eq!(p.format_elapsed(), "00:00");
        p.advance_time(65_400);
        assert_eq!(p.format_elapsed(), "01:05");

        p.pause();
        assert!(p.paused);
        p.advance_time(30_000);
        assert_eq!(p.format_elapsed(), "01:05");

        assert!(!p.toggle_pause());
        p.advance_time(55_000);
        assert_eq!(p.format_elapsed(), "02:00");

        p.reset_timer();
        assert_eq!(p.elapsed_ms, 0);
        assert_eq!(p.format_elapsed(), "00:00");
    }

    #[test]
    fn presenter_state_speaker_notes_and_next_slide_lookup() {
        let mut s1 = Slide::new("Intro", SlideLayout::Title);
        s1.notes = "Welcome everyone".into();
        let mut s2 = Slide::new("Details", SlideLayout::TitleAndContent);
        s2.notes = "Deep dive metrics".into();
        let slides = vec![s1, s2];

        let mut p = PresenterState::new(slides.len());
        assert_eq!(p.speaker_notes(&slides), "Welcome everyone");
        assert_eq!(
            p.next_slide(&slides).map(|s| s.title.as_str()),
            Some("Details")
        );

        p.go_next();
        assert_eq!(p.speaker_notes(&slides), "Deep dive metrics");
        assert!(p.next_slide(&slides).is_none());
    }

    #[test]
    fn align_selected_delegates_to_engine_single_and_multi() {
        let mut slide = Slide::new("Align Test", SlideLayout::Blank);
        slide.elements = vec![
            make_el(10, 100.0, 120.0, 80.0, 40.0, "A"),
            make_el(20, 220.0, 160.0, 120.0, 60.0, "B"),
            make_el(30, 500.0, 300.0, 60.0, 40.0, "Unselected"),
        ];

        assert_eq!(align_selected(&mut slide, &[0, 1], AlignMode::Left), 2);
        assert!((slide.elements[0].x - 100.0).abs() < 1e-3);
        assert!((slide.elements[1].x - 100.0).abs() < 1e-3);
        assert!((slide.elements[2].x - 500.0).abs() < 1e-3);

        assert_eq!(align_selected(&mut slide, &[0, 1], AlignMode::Bottom), 2);
        assert!((slide.elements[0].y + slide.elements[0].h - 220.0).abs() < 1e-3);
        assert!((slide.elements[1].y + slide.elements[1].h - 220.0).abs() < 1e-3);

        assert_eq!(align_selected(&mut slide, &[2], AlignMode::CenterH), 1);
        assert!((slide.elements[2].x + slide.elements[2].w * 0.5 - 480.0).abs() < 1e-3);
    }

    #[test]
    fn distribute_selected_horizontal_and_vertical_equal_gaps() {
        let mut slide = Slide::new("Distribute Test", SlideLayout::Blank);
        slide.elements = vec![
            make_el(1, 50.0, 50.0, 60.0, 30.0, "1"),
            make_el(2, 140.0, 110.0, 60.0, 30.0, "2"),
            make_el(3, 350.0, 260.0, 60.0, 30.0, "3"),
        ];

        assert_eq!(
            distribute_selected(&mut slide, &[0, 1, 2], DistributeMode::Horizontal),
            3
        );
        let gap1 = slide.elements[1].x - (slide.elements[0].x + slide.elements[0].w);
        let gap2 = slide.elements[2].x - (slide.elements[1].x + slide.elements[1].w);
        assert!((gap1 - gap2).abs() < 1e-3);

        assert_eq!(
            distribute_selected(&mut slide, &[0, 1, 2], DistributeMode::Vertical),
            3
        );
        let vgap1 = slide.elements[1].y - (slide.elements[0].y + slide.elements[0].h);
        let vgap2 = slide.elements[2].y - (slide.elements[1].y + slide.elements[1].h);
        assert!((vgap1 - vgap2).abs() < 1e-3);
    }

    #[test]
    fn apply_master_and_layout_preset_to_deck_and_idempotency() {
        let mut deck = Presentation::new("Master Deck");
        let master = SlideMaster {
            header_text: "Acme Corp".into(),
            footer_text: "Confidential".into(),
            show_slide_number: true,
            ..SlideMaster::midnight()
        };

        apply_master_to_deck(&mut deck, &master);
        let first_count = deck.slides[0].elements.len();
        assert!(first_count >= 3);
        assert_eq!(deck.slides[0].background_override, Some(master.background));

        // Re-applying master must replace chrome idempotently without duplication.
        apply_master_to_deck(&mut deck, &master);
        assert_eq!(deck.slides[0].elements.len(), first_count);

        assert!(apply_preset_to_active_slide(
            &mut deck,
            LayoutPreset::Comparison,
            &master
        ));
        assert_eq!(deck.slides[0].layout, SlideLayout::TwoColumn);
        assert!(set_active_slide_transition(
            &mut deck,
            SlideTransition::new(TransitionKind::Zoom, 500)
        ));
        assert_eq!(deck.slides[0].transition, TransitionKind::Zoom);
        assert_eq!(deck.slides[0].transition_duration_ms, 500);
    }

    #[test]
    fn animation_preview_timeline_progression_loop_and_reset() {
        let mut slide = Slide::new("Anim", SlideLayout::Blank);
        slide.animations = vec![
            ElementAnimation::new(1, AnimationKind::FadeIn, 0, 100, 400),
            ElementAnimation::new(2, AnimationKind::FlyInBottom, 1, 300, 500),
        ];

        let mut preview = AnimationPreviewState::new();
        preview.start(&slide);
        assert!(preview.playing);
        assert_eq!(preview.total_duration_ms, 800);
        assert_eq!(preview.active_animations(&slide).len(), 0);

        assert!(preview.advance(350));
        assert_eq!(preview.elapsed_ms, 350);
        assert_eq!(preview.active_animations(&slide).len(), 2);

        assert!(!preview.advance(500));
        assert!(!preview.playing);
        assert_eq!(preview.elapsed_ms, 800);

        // Looping mode wraps cleanly.
        preview.loop_playback = true;
        preview.start(&slide);
        assert!(preview.advance(950));
        assert_eq!(preview.elapsed_ms, 150);

        preview.reset();
        assert!(!preview.playing);
        assert_eq!(preview.elapsed_ms, 0);
    }

    #[test]
    fn animation_preview_transform_lookup_matches_eval_progress() {
        let mut slide = Slide::new("Anim Transform", SlideLayout::Blank);
        let anim = ElementAnimation::new(42, AnimationKind::FlyInLeft, 0, 200, 400);
        slide.animations = vec![anim.clone()];

        let mut preview = AnimationPreviewState::new();
        preview.start(&slide);

        let before = preview.transform_for_element(&slide, 42);
        assert!((before.alpha - 0.0).abs() < 1e-4);
        assert!((before.dx + 120.0).abs() < 1e-3);

        preview.advance(400);
        let (ea, edx, edy, es) = eval_animation_progress(&anim, 400);
        let mid = preview.transform_for_element(&slide, 42);
        assert!((mid.alpha - ea).abs() < 1e-4);
        assert!((mid.dx - edx).abs() < 1e-4);
        assert!((mid.dy - edy).abs() < 1e-4);
        assert!((mid.scale - es).abs() < 1e-4);

        // Unanimated element stays at identity transform.
        let idle = preview.transform_for_element(&slide, 999);
        assert_eq!(idle, ElementAnimTransform::default());
    }

    #[test]
    fn rotation_normalization_and_aspect_preserving_resize() {
        let mut slide = Slide::new("Transform", SlideLayout::Blank);
        slide.elements = vec![make_el(7, 100.0, 100.0, 200.0, 100.0, "Box")];

        assert_eq!(rotate_selected(&mut slide, &[0], 270.0), 1);
        assert!((slide.element_rotation(7) - (-90.0)).abs() < 1e-3);

        assert_eq!(set_selected_rotation(&mut slide, &[0], 45.0), 1);
        assert!((slide.element_rotation(7) - 45.0).abs() < 1e-3);

        assert!(resize_selected_preserving_aspect(
            &mut slide, 0, 300.0, 0.0, true
        ));
        assert!((slide.elements[0].w - 300.0).abs() < 1e-3);
        assert!((slide.elements[0].h - 150.0).abs() < 1e-3);

        assert!(!resize_selected_preserving_aspect(
            &mut slide, 5, 100.0, 100.0, true
        ));
    }

    #[test]
    fn find_and_replace_across_slides_and_speaker_notes() {
        let mut s1 = Slide::new("Legacy Launch", SlideLayout::Title);
        s1.notes = "Mention legacy pricing gently.".into();
        s1.elements = vec![make_el(1, 50.0, 50.0, 100.0, 40.0, "Legacy banner")];

        let mut s2 = Slide::new("Roadmap", SlideLayout::TitleAndContent);
        s2.bullets = vec!["Migrate legacy module".into()];

        let mut deck = Presentation::new("Search Demo");
        deck.slides = vec![s1, s2];

        let found = search_deck(&deck, "legacy", false);
        assert_eq!(found.len(), 4);
        assert!(found.iter().any(|m| m.location == MatchLocation::Notes));

        let summary = replace_all_in_deck(&mut deck, "legacy", "Vellum", false);
        assert_eq!(summary.total_replacements, 4);
        assert_eq!(summary.slides_affected, 2);
        assert!(deck.slides[0].notes.contains("Vellum"));
        assert!(deck.slides[1].bullets[0].contains("Vellum"));
    }
}
