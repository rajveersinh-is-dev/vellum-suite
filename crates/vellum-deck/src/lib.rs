//! Vellum Deck presentation engine: slides, layouts, themes, shapes, text boxes,
//! embedded tables & charts, alignment, distribution, z-order layers, grouping,
//! transitions, speaker notes, SVG export, and PPTX/ODP/PDF conversion.

use serde::{Deserialize, Serialize};
use vellum_core::{ChartSpec, ColorRgba, Result};
use vellum_formats::{
    SlideTextData, export_odp, export_pptx, import_odp, import_pptx, svg_document, xml_escape,
};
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
    #[serde(default)]
    pub group_id: Option<u64>,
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
        }
    }

    pub fn bring_to_front(&mut self, idx: usize) {
        if idx < self.elements.len() {
            let el = self.elements.remove(idx);
            self.elements.push(el);
        }
    }

    pub fn send_to_back(&mut self, idx: usize) {
        if idx < self.elements.len() {
            let el = self.elements.remove(idx);
            self.elements.insert(0, el);
        }
    }

    pub fn align_elements_left(&mut self, x: f32) {
        for el in &mut self.elements {
            el.x = x;
        }
    }

    pub fn distribute_horizontally(&mut self, start_x: f32, end_x: f32) {
        let n = self.elements.len();
        if n < 2 {
            return;
        }
        let step = (end_x - start_x) / (n - 1) as f32;
        for (i, el) in self.elements.iter_mut().enumerate() {
            el.x = start_x + i as f32 * step;
        }
    }

    pub fn to_svg(&self, theme: &DeckTheme) -> String {
        let bg = self.background_override.unwrap_or(theme.background);
        let mut body = format!(
            "<rect x=\"0\" y=\"0\" width=\"960\" height=\"540\" fill=\"{}\"/>\n<rect x=\"0\" y=\"0\" width=\"960\" height=\"10\" fill=\"{}\"/>\n",
            bg.to_hash_hex(),
            theme.accent.to_hash_hex()
        );
        body.push_str(&format!(
            "<text x=\"64\" y=\"76\" font-family=\"sans-serif\" font-size=\"28\" font-weight=\"bold\" fill=\"{}\">{}</text>\n",
            theme.title_color.to_hash_hex(),
            xml_escape(&self.title)
        ));
        let mut y = 136.0;
        for b in &self.bullets {
            body.push_str(&format!(
                "<text x=\"80\" y=\"{y}\" font-family=\"sans-serif\" font-size=\"18\" fill=\"{}\">* {}</text>\n",
                theme.body_color.to_hash_hex(),
                xml_escape(b)
            ));
            y += 30.0;
        }
        for el in &self.elements {
            body.push_str(&format!(
                "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"6\" fill=\"{}\" stroke=\"{}\" stroke-width=\"1.5\"/>\n<text x=\"{}\" y=\"{}\" font-family=\"sans-serif\" font-size=\"{}\" fill=\"{}\">{}</text>\n",
                el.x, el.y, el.w, el.h, el.fill.to_hash_hex(), el.stroke.to_hash_hex(), el.x + 10.0, el.y + el.h * 0.5 + 4.0, el.font_size, el.text_color.to_hash_hex(), xml_escape(&el.text)
            ));
        }
        svg_document(960.0, 540.0, &body)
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
        deck
    }

    pub fn export_pptx_bytes(&self) -> Result<Vec<u8>> {
        export_pptx(&self.to_slide_text_data())
    }

    pub fn import_pptx_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_slide_text_data(title, import_pptx(bytes)?))
    }

    pub fn export_odp_bytes(&self) -> Result<Vec<u8>> {
        export_odp(&self.to_slide_text_data())
    }

    pub fn import_odp_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_slide_text_data(title, import_odp(bytes)?))
    }

    pub fn to_pdf(&self) -> PdfDocument {
        let mut doc = PdfDocument::new(&self.title);
        doc.author = self.author.clone();
        let total = self.slides.len();
        for (idx, slide) in self.slides.iter().enumerate() {
            let mut page = PdfPage::new(960.0, 540.0);
            let bg = slide.background_override.unwrap_or(self.theme.background);
            page.fill_rect(0.0, 0.0, 960.0, 540.0, bg);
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
            if let Some(chart) = &slide.chart {
                page.draw_chart(chart, 480.0, 140.0, 410.0, 250.0);
            }
            if let Some(tbl) = &slide.table {
                let cols = tbl.first().map(|r| r.len()).unwrap_or(1).max(1);
                page.draw_table(
                    64.0,
                    280.0,
                    &vec![380.0 / cols as f32; cols],
                    tbl,
                    true,
                    10.0,
                );
            }
            for el in &slide.elements {
                page.fill_rounded_rect(el.x, el.y, el.w, el.h, 6.0, el.fill);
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
}
