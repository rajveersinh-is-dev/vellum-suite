//! Vellum Deck presentation engine: slides, layouts, themes, shapes, text boxes,
//! tables, charts, transitions, animations, speaker notes, alignment, and PPTX/PDF export.

use serde::{Deserialize, Serialize};
use vellum_core::{ColorRgba, Result};
use vellum_formats::{SlideTextData, export_pptx, import_pptx};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlideLayout {
    Title,
    TitleAndContent,
    TwoColumn,
    SectionHeader,
    Blank,
}

impl SlideLayout {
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
        }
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
            "Fast PDF and PPTX export".into(),
        ];

        Self {
            title: title.to_string(),
            author: "Local User".to_string(),
            theme: DeckTheme::default(),
            slides: vec![s1, s2],
            active_slide: 0,
            grid_snap: true,
            grid_size: 16.0,
        }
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

    pub fn export_pptx_bytes(&self) -> Result<Vec<u8>> {
        let data: Vec<SlideTextData> = self
            .slides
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
            .collect();
        export_pptx(&data)
    }

    pub fn import_pptx_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        let imported = import_pptx(bytes)?;
        let mut deck = Self::new(title);
        deck.slides = imported
            .into_iter()
            .map(|s| {
                let mut sl = Slide::new(s.title, SlideLayout::TitleAndContent);
                sl.bullets = s.bullets;
                sl.notes = s.notes;
                sl
            })
            .collect();
        if deck.slides.is_empty() {
            deck.slides.push(Slide::new("Slide 1", SlideLayout::Title));
        }
        Ok(deck)
    }

    pub fn to_pdf(&self) -> PdfDocument {
        let mut doc = PdfDocument::new(&self.title);
        doc.author = self.author.clone();
        let total = self.slides.len();
        for (idx, slide) in self.slides.iter().enumerate() {
            let mut page = PdfPage::new(960.0, 540.0); // 16:9 widescreen
            let bg = slide.background_override.unwrap_or(self.theme.background);
            page.fill_rect(0.0, 0.0, 960.0, 540.0, bg);
            // Accent bar
            page.fill_rect(0.0, 0.0, 960.0, 10.0, self.theme.accent);

            if slide.layout == SlideLayout::Title {
                page.draw_text(
                    &slide.title,
                    72.0,
                    180.0,
                    PdfFont::HelveticaBold,
                    38.0,
                    self.theme.title_color,
                );
                page.draw_text(
                    &slide.subtitle,
                    72.0,
                    240.0,
                    PdfFont::Helvetica,
                    20.0,
                    self.theme.body_color,
                );
            } else {
                page.draw_text(
                    &slide.title,
                    64.0,
                    48.0,
                    PdfFont::HelveticaBold,
                    28.0,
                    self.theme.title_color,
                );
                page.draw_line(64.0, 92.0, 896.0, 92.0, self.theme.accent, 2.0);
                let mut y = 128.0;
                for b in &slide.bullets {
                    y = page.draw_wrapped_text(
                        &format!("*  {b}"),
                        80.0,
                        y,
                        800.0,
                        PdfFont::Helvetica,
                        18.0,
                        1.45,
                        self.theme.body_color,
                    );
                    y += 10.0;
                }
            }
            for el in &slide.elements {
                page.fill_rect(el.x, el.y, el.w, el.h, el.fill);
                page.stroke_rect(el.x, el.y, el.w, el.h, el.stroke, 1.0);
                page.draw_text(
                    &el.text,
                    el.x + 8.0,
                    el.y + 8.0,
                    PdfFont::Helvetica,
                    el.font_size,
                    el.text_color,
                );
            }
            page.draw_text(
                &format!("{}  |  {} / {}", self.title, idx + 1, total),
                64.0,
                506.0,
                PdfFont::Helvetica,
                10.0,
                self.theme.body_color,
            );
            doc.add_page(page);
        }
        doc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deck_pptx_and_pdf_roundtrip() {
        let mut deck = Presentation::new("Launch Deck");
        deck.add_slide(SlideLayout::TwoColumn);
        assert_eq!(deck.slides.len(), 3);
        let pptx = deck.export_pptx_bytes().unwrap();
        let back = Presentation::import_pptx_bytes("Launch Deck", &pptx).unwrap();
        assert_eq!(back.slides.len(), 3);
        let pdf = deck.to_pdf().to_bytes().unwrap();
        assert!(pdf.starts_with(b"%PDF-1.4\n"));
    }
}
