//! Pure-Rust note engine extensions for Vellum Note:
//! - Markdown / Rich block parser & renderer model (headings, lists, checklists,
//!   code fences, callouts, tables, horizontal rules, inline spans)
//! - Freehand Ink / Sketch canvas model with undo/redo, erase, bbox, SVG & JSON codec
//! - Nested section group tree with safe CRUD, flatten, reorder, and cycle guard
//! - Attachment manager with safe filename sanitization and size bounds
//! - XSS-safe HTML export, formatted PDF export (`vellum-pdf`), and Markdown folder import

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use vellum_core::ColorRgba;
use vellum_pdf::{PdfDocument, PdfFont, PdfPage};

// ---------------------------------------------------------------------------
// 1. Markdown / Rich Block Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineSpan {
    Text(String),
    Bold(String),
    Italic(String),
    Code(String),
    WikiLink(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalloutKind {
    Note,
    Tip,
    Warning,
    Important,
}

impl CalloutKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Note => "NOTE",
            Self::Tip => "TIP",
            Self::Warning => "WARNING",
            Self::Important => "IMPORTANT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteBlock {
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
    },
    BulletItem {
        spans: Vec<InlineSpan>,
    },
    NumberedItem {
        number: usize,
        spans: Vec<InlineSpan>,
    },
    ChecklistItem {
        done: bool,
        spans: Vec<InlineSpan>,
    },
    CodeFence {
        language: String,
        code: String,
    },
    Callout {
        kind: CalloutKind,
        lines: Vec<Vec<InlineSpan>>,
    },
    Table {
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
    },
    HorizontalRule,
}

fn push_plain(out: &mut Vec<InlineSpan>, buf: &mut String) {
    if !buf.is_empty() {
        out.push(InlineSpan::Text(std::mem::take(buf)));
    }
}

/// Parses inline `**bold**`, `*italic*`, `` `code` ``, and `[[WikiLink]]` spans.
/// Pure-Rust, UTF-8 safe, and never panics on unclosed delimiters.
pub fn parse_inline_spans(text: &str) -> Vec<InlineSpan> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut rest = text;

    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("[[")
            && let Some(end) = after.find("]]")
            && !after[..end].contains('\n')
        {
            let target = after[..end].trim();
            if !target.is_empty() {
                push_plain(&mut out, &mut buf);
                out.push(InlineSpan::WikiLink(target.to_string()));
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("`")
            && let Some(end) = after.find('`')
            && end > 0
        {
            push_plain(&mut out, &mut buf);
            out.push(InlineSpan::Code(after[..end].to_string()));
            rest = &after[end + 1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("**")
            && let Some(end) = after.find("**")
            && end > 0
        {
            push_plain(&mut out, &mut buf);
            out.push(InlineSpan::Bold(after[..end].to_string()));
            rest = &after[end + 2..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('*')
            && let Some(end) = after.find('*')
            && end > 0
        {
            push_plain(&mut out, &mut buf);
            out.push(InlineSpan::Italic(after[..end].to_string()));
            rest = &after[end + 1..];
            continue;
        }

        let mut chars = rest.chars();
        if let Some(ch) = chars.next() {
            buf.push(ch);
            rest = chars.as_str();
        }
    }
    push_plain(&mut out, &mut buf);
    out
}

fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    inner.split('|').map(|c| c.trim().to_string()).collect()
}

fn is_table_separator_line(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('|') && !trimmed.contains('-') {
        return false;
    }
    let cells = split_table_row(trimmed);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            !t.is_empty() && t.chars().all(|ch| ch == '-' || ch == ':') && t.contains('-')
        })
}

fn is_horizontal_rule(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 3 {
        return false;
    }
    let first = t.chars().next().unwrap_or(' ');
    matches!(first, '-' | '*' | '_')
        && t.chars().all(|c| c == first || c == ' ')
        && t.chars().filter(|&c| c == first).count() >= 3
}

fn parse_callout_marker(line: &str) -> Option<CalloutKind> {
    let t = line.trim_start().strip_prefix('>')?.trim();
    let upper = t.to_ascii_uppercase();
    match upper.as_str() {
        "[!NOTE]" => Some(CalloutKind::Note),
        "[!TIP]" => Some(CalloutKind::Tip),
        "[!WARNING]" => Some(CalloutKind::Warning),
        "[!IMPORTANT]" => Some(CalloutKind::Important),
        _ => None,
    }
}

fn parse_numbered_prefix(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let dot = trimmed.find('.')?;
    if dot == 0 {
        return None;
    }
    let num_str = &trimmed[..dot];
    if !num_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let rest = trimmed[dot + 1..].strip_prefix(' ')?;
    let number = num_str.parse::<usize>().ok()?;
    Some((number, rest))
}

/// Parses a Markdown note body into structured [`NoteBlock`] items.
pub fn parse_note_blocks(text: &str) -> Vec<NoteBlock> {
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Code fence.
        if let Some(lang) = trimmed.strip_prefix("```") {
            let language = lang.trim().to_string();
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() {
                if lines[i].trim().starts_with("```") {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(NoteBlock::CodeFence {
                language,
                code: code_lines.join("\n"),
            });
            continue;
        }

        // Callout (`> [!NOTE]`, `> [!WARNING]`, etc.).
        if let Some(kind) = parse_callout_marker(line) {
            let mut callout_lines = Vec::new();
            i += 1;
            while i < lines.len() {
                if let Some(body) = lines[i].trim_start().strip_prefix('>') {
                    callout_lines.push(parse_inline_spans(body.trim()));
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(NoteBlock::Callout {
                kind,
                lines: callout_lines,
            });
            continue;
        }

        // Horizontal rule.
        if is_horizontal_rule(line) {
            blocks.push(NoteBlock::HorizontalRule);
            i += 1;
            continue;
        }

        // Heading (# through ######).
        let hash_count = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hash_count)
            && trimmed
                .as_bytes()
                .get(hash_count)
                .is_some_and(|&b| b == b' ')
        {
            let content = trimmed[hash_count + 1..].trim();
            blocks.push(NoteBlock::Heading {
                level: hash_count as u8,
                spans: parse_inline_spans(content),
            });
            i += 1;
            continue;
        }

        // Markdown pipe table (header row followed by separator row).
        if trimmed.contains('|') && i + 1 < lines.len() && is_table_separator_line(lines[i + 1]) {
            let headers: Vec<Vec<InlineSpan>> = split_table_row(line)
                .into_iter()
                .map(|c| parse_inline_spans(&c))
                .collect();
            let col_count = headers.len().max(1);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].trim().contains('|') && !lines[i].trim().is_empty() {
                let mut cells = split_table_row(lines[i]);
                if cells.len() < col_count {
                    cells.resize(col_count, String::new());
                } else if cells.len() > col_count {
                    cells.truncate(col_count);
                }
                rows.push(cells.into_iter().map(|c| parse_inline_spans(&c)).collect());
                i += 1;
            }
            blocks.push(NoteBlock::Table { headers, rows });
            continue;
        }

        // Checklist item (`- [ ]`, `- [x]`, `- [X]`).
        if let Some(rest) = trimmed
            .strip_prefix("- [ ] ")
            .or_else(|| trimmed.strip_prefix("* [ ] "))
        {
            blocks.push(NoteBlock::ChecklistItem {
                done: false,
                spans: parse_inline_spans(rest),
            });
            i += 1;
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- [x] ")
            .or_else(|| trimmed.strip_prefix("- [X] "))
            .or_else(|| trimmed.strip_prefix("* [x] "))
            .or_else(|| trimmed.strip_prefix("* [X] "))
        {
            blocks.push(NoteBlock::ChecklistItem {
                done: true,
                spans: parse_inline_spans(rest),
            });
            i += 1;
            continue;
        }

        // Bullet item.
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            blocks.push(NoteBlock::BulletItem {
                spans: parse_inline_spans(rest),
            });
            i += 1;
            continue;
        }

        // Numbered item.
        if let Some((number, rest)) = parse_numbered_prefix(line) {
            blocks.push(NoteBlock::NumberedItem {
                number,
                spans: parse_inline_spans(rest),
            });
            i += 1;
            continue;
        }

        // Paragraph (joins consecutive plain lines).
        let mut para_lines = vec![trimmed];
        i += 1;
        while i < lines.len() {
            let next = lines[i].trim();
            if next.is_empty()
                || next.starts_with('#')
                || next.starts_with("```")
                || next.starts_with("- ")
                || next.starts_with("* ")
                || next.starts_with('>')
                || is_horizontal_rule(next)
                || parse_numbered_prefix(next).is_some()
            {
                break;
            }
            para_lines.push(next);
            i += 1;
        }
        blocks.push(NoteBlock::Paragraph {
            spans: parse_inline_spans(&para_lines.join(" ")),
        });
    }

    blocks
}

pub fn spans_to_plain(spans: &[InlineSpan]) -> String {
    let mut out = String::new();
    for s in spans {
        match s {
            InlineSpan::Text(t)
            | InlineSpan::Bold(t)
            | InlineSpan::Italic(t)
            | InlineSpan::Code(t)
            | InlineSpan::WikiLink(t) => out.push_str(t),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 2. Freehand Ink / Sketch Model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct InkPoint {
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct InkStroke {
    pub id: u64,
    pub color_hex: String,
    pub width: f32,
    pub points: Vec<InkPoint>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(dead_code)]
pub struct InkBBox {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InkCanvas {
    pub width: f32,
    pub height: f32,
    pub strokes: Vec<InkStroke>,
    #[serde(skip)]
    undo_stack: Vec<Vec<InkStroke>>,
    #[serde(skip)]
    redo_stack: Vec<Vec<InkStroke>>,
}

fn sanitize_hex_color(raw: &str) -> String {
    let t = raw.trim();
    if let Some(hex) = t.strip_prefix('#')
        && (hex.len() == 3 || hex.len() == 6)
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return format!("#{hex}");
    }
    "#111827".to_string()
}

#[allow(dead_code)]
impl InkCanvas {
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width: width.max(1.0),
            height: height.max(1.0),
            strokes: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn add_stroke(&mut self, mut stroke: InkStroke) {
        if stroke.points.is_empty() {
            return;
        }
        stroke.color_hex = sanitize_hex_color(&stroke.color_hex);
        stroke.width = stroke.width.clamp(0.5, 64.0);
        self.undo_stack.push(self.strokes.clone());
        self.redo_stack.clear();
        self.strokes.push(stroke);
    }

    /// Removes any stroke that has a point within `radius` units of `(x, y)`.
    /// Returns the number of erased strokes.
    pub fn erase_near(&mut self, x: f32, y: f32, radius: f32) -> usize {
        let r2 = radius.max(0.0) * radius.max(0.0);
        let hit_any = self.strokes.iter().any(|s| {
            s.points.iter().any(|p| {
                let dx = p.x - x;
                let dy = p.y - y;
                dx * dx + dy * dy <= r2
            })
        });
        if !hit_any {
            return 0;
        }
        self.undo_stack.push(self.strokes.clone());
        self.redo_stack.clear();
        let before = self.strokes.len();
        self.strokes.retain(|s| {
            !s.points.iter().any(|p| {
                let dx = p.x - x;
                let dy = p.y - y;
                dx * dx + dy * dy <= r2
            })
        });
        before - self.strokes.len()
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.strokes, prev);
        self.redo_stack.push(cur);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.strokes, next);
        self.undo_stack.push(cur);
        true
    }

    pub fn bounding_box(&self) -> Option<InkBBox> {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut found = false;

        for s in &self.strokes {
            for p in &s.points {
                if !p.x.is_finite() || !p.y.is_finite() {
                    continue;
                }
                found = true;
                min_x = min_x.min(p.x);
                min_y = min_y.min(p.y);
                max_x = max_x.max(p.x);
                max_y = max_y.max(p.y);
            }
        }
        if found {
            Some(InkBBox {
                min_x,
                min_y,
                max_x,
                max_y,
            })
        } else {
            None
        }
    }

    /// Exports the canvas to standalone SVG markup (safe for HTML embedding/printing).
    pub fn to_svg(&self) -> String {
        let mut svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {:.2} {:.2}\" width=\"{:.0}\" height=\"{:.0}\">\n",
            self.width, self.height, self.width, self.height
        );
        for s in &self.strokes {
            if s.points.is_empty() {
                continue;
            }
            let color = sanitize_hex_color(&s.color_hex);
            let pts: Vec<String> = s
                .points
                .iter()
                .map(|p| format!("{:.2},{:.2}", p.x, p.y))
                .collect();
            svg.push_str(&format!(
                "  <polyline fill=\"none\" stroke=\"{color}\" stroke-width=\"{:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" points=\"{}\" />\n",
                s.width,
                pts.join(" ")
            ));
        }
        svg.push_str("</svg>\n");
        svg
    }

    /// Serializes this canvas to a compact deterministic JSON string (zero external deps).
    pub fn to_json(&self) -> String {
        let mut out = format!(
            "{{\"width\":{:.4},\"height\":{:.4},\"strokes\":[",
            self.width, self.height
        );
        for (si, s) in self.strokes.iter().enumerate() {
            if si > 0 {
                out.push(',');
            }
            let color = sanitize_hex_color(&s.color_hex);
            out.push_str(&format!(
                "{{\"id\":{},\"color_hex\":\"{color}\",\"width\":{:.4},\"points\":[",
                s.id, s.width
            ));
            for (pi, p) in s.points.iter().enumerate() {
                if pi > 0 {
                    out.push(',');
                }
                out.push_str(&format!("[{:.4},{:.4},{:.4}]", p.x, p.y, p.pressure));
            }
            out.push_str("]}");
        }
        out.push_str("]}");
        out
    }

    /// Parses a canvas produced by [`InkCanvas::to_json`].
    pub fn from_json(json: &str) -> Result<Self, String> {
        let s = json.trim();
        let width = extract_json_f32(s, "\"width\":")?;
        let height = extract_json_f32(s, "\"height\":")?;
        let strokes_start = s
            .find("\"strokes\":[")
            .ok_or_else(|| "Missing strokes array".to_string())?
            + "\"strokes\":[".len();
        let strokes_end = s
            .rfind(']')
            .ok_or_else(|| "Unterminated strokes array".to_string())?;
        if strokes_end < strokes_start {
            return Err("Malformed strokes array".to_string());
        }
        let body = s[strokes_start..strokes_end].trim();
        let mut strokes = Vec::new();

        if !body.is_empty() {
            let mut pos = 0usize;
            while let Some(rel_open) = body[pos..].find('{') {
                let obj_start = pos + rel_open;
                let Some(rel_close) = body[obj_start..].find('}') else {
                    return Err("Unterminated stroke object".to_string());
                };
                let obj_end = obj_start + rel_close;
                let obj = &body[obj_start..=obj_end];
                let id = extract_json_f32(obj, "\"id\":")? as u64;
                let color_hex = extract_json_str(obj, "\"color_hex\":\"")?;
                let stroke_w = extract_json_f32(obj, "\"width\":")?;
                let pts_start = obj
                    .find("\"points\":[")
                    .ok_or_else(|| "Missing points array".to_string())?
                    + "\"points\":[".len();
                let pts_end = obj[pts_start..]
                    .rfind(']')
                    .map(|r| pts_start + r)
                    .ok_or_else(|| "Unterminated points array".to_string())?;
                let pts_body = obj[pts_start..pts_end].trim();
                let mut points = Vec::new();
                let mut ppos = 0usize;
                while let Some(ro) = pts_body[ppos..].find('[') {
                    let ps = ppos + ro + 1;
                    let Some(rc) = pts_body[ps..].find(']') else {
                        return Err("Unterminated point tuple".to_string());
                    };
                    let tuple = &pts_body[ps..ps + rc];
                    let nums: Vec<f32> = tuple
                        .split(',')
                        .map(|n| {
                            n.trim()
                                .parse::<f32>()
                                .map_err(|_| format!("Invalid float '{n}'"))
                        })
                        .collect::<Result<_, _>>()?;
                    if nums.len() != 3 {
                        return Err("Point tuple must have 3 values".to_string());
                    }
                    points.push(InkPoint {
                        x: nums[0],
                        y: nums[1],
                        pressure: nums[2],
                    });
                    ppos = ps + rc + 1;
                }
                strokes.push(InkStroke {
                    id,
                    color_hex: sanitize_hex_color(&color_hex),
                    width: stroke_w.clamp(0.5, 64.0),
                    points,
                });
                pos = obj_end + 1;
            }
        }

        Ok(Self {
            width: width.max(1.0),
            height: height.max(1.0),
            strokes,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }
}

#[allow(dead_code)]
fn extract_json_f32(src: &str, key: &str) -> Result<f32, String> {
    let start = src.find(key).ok_or_else(|| format!("Missing key {key}"))? + key.len();
    let rest = src[start..].trim_start();
    let end = rest
        .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
        .unwrap_or(rest.len());
    rest[..end]
        .parse::<f32>()
        .map_err(|_| format!("Invalid number for {key}"))
}

#[allow(dead_code)]
fn extract_json_str(src: &str, key: &str) -> Result<String, String> {
    let start = src.find(key).ok_or_else(|| format!("Missing key {key}"))? + key.len();
    let end = src[start..]
        .find('"')
        .ok_or_else(|| format!("Unterminated string for {key}"))?;
    Ok(src[start..start + end].to_string())
}

// ---------------------------------------------------------------------------
// 3. Nested Section Groups
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct SectionGroup {
    pub id: u64,
    pub name: String,
    pub parent_id: Option<u64>,
    pub section_indices: Vec<usize>,
    pub order: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct SectionGroupTree {
    pub groups: Vec<SectionGroup>,
    next_id: u64,
}

#[allow(dead_code)]
impl SectionGroupTree {
    pub fn new() -> Self {
        Self {
            groups: Vec::new(),
            next_id: 1,
        }
    }

    pub fn add_group(&mut self, name: &str, parent_id: Option<u64>) -> Result<u64, &'static str> {
        let clean = name.trim();
        if clean.is_empty() {
            return Err("Group name cannot be empty");
        }
        if let Some(pid) = parent_id
            && !self.groups.iter().any(|g| g.id == pid)
        {
            return Err("Parent group does not exist");
        }
        let id = self.next_id;
        self.next_id += 1;
        let order = self
            .groups
            .iter()
            .filter(|g| g.parent_id == parent_id)
            .count();
        self.groups.push(SectionGroup {
            id,
            name: clean.to_string(),
            parent_id,
            section_indices: Vec::new(),
            order,
        });
        Ok(id)
    }

    pub fn rename_group(&mut self, id: u64, new_name: &str) -> Result<(), &'static str> {
        let clean = new_name.trim();
        if clean.is_empty() {
            return Err("Group name cannot be empty");
        }
        let Some(g) = self.groups.iter_mut().find(|g| g.id == id) else {
            return Err("Group not found");
        };
        g.name = clean.to_string();
        Ok(())
    }

    /// Returns `true` if `candidate_parent` is `id` itself or a descendant of `id`.
    fn would_create_cycle(&self, id: u64, candidate_parent: u64) -> bool {
        let mut cur = Some(candidate_parent);
        let mut visited = HashSet::new();
        while let Some(cid) = cur {
            if cid == id {
                return true;
            }
            if !visited.insert(cid) {
                return true;
            }
            cur = self
                .groups
                .iter()
                .find(|g| g.id == cid)
                .and_then(|g| g.parent_id);
        }
        false
    }

    pub fn move_group(&mut self, id: u64, new_parent_id: Option<u64>) -> Result<(), &'static str> {
        if !self.groups.iter().any(|g| g.id == id) {
            return Err("Group not found");
        }
        if let Some(pid) = new_parent_id {
            if !self.groups.iter().any(|g| g.id == pid) {
                return Err("Target parent does not exist");
            }
            if self.would_create_cycle(id, pid) {
                return Err("Cannot move a group into itself or a descendant");
            }
        }
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
            g.parent_id = new_parent_id;
        }
        Ok(())
    }

    /// Removes `id` and re-parents its direct children to the removed group's parent.
    pub fn remove_group(&mut self, id: u64) -> bool {
        let Some(parent_id) = self.groups.iter().find(|g| g.id == id).map(|g| g.parent_id) else {
            return false;
        };
        self.groups.retain(|g| g.id != id);
        for g in &mut self.groups {
            if g.parent_id == Some(id) {
                g.parent_id = parent_id;
            }
        }
        true
    }

    pub fn reorder_group(&mut self, id: u64, new_order: usize) -> bool {
        let Some(parent_id) = self.groups.iter().find(|g| g.id == id).map(|g| g.parent_id) else {
            return false;
        };
        let mut sibling_ids: Vec<(usize, u64)> = self
            .groups
            .iter()
            .filter(|g| g.parent_id == parent_id)
            .map(|g| (g.order, g.id))
            .collect();
        sibling_ids.sort_by_key(|&(ord, gid)| (ord, gid));
        let Some(pos) = sibling_ids.iter().position(|&(_, gid)| gid == id) else {
            return false;
        };
        let entry = sibling_ids.remove(pos);
        let insert_at = new_order.min(sibling_ids.len());
        sibling_ids.insert(insert_at, entry);
        for (idx, (_, gid)) in sibling_ids.into_iter().enumerate() {
            if let Some(g) = self.groups.iter_mut().find(|g| g.id == gid) {
                g.order = idx;
            }
        }
        true
    }

    /// Returns `(depth, &SectionGroup)` in deterministic depth-first order.
    pub fn flatten_dfs(&self) -> Vec<(usize, &SectionGroup)> {
        let mut out = Vec::new();
        let mut visited = HashSet::new();
        self.dfs_inner(None, 0, &mut visited, &mut out);
        out
    }

    fn dfs_inner<'a>(
        &'a self,
        parent_id: Option<u64>,
        depth: usize,
        visited: &mut HashSet<u64>,
        out: &mut Vec<(usize, &'a SectionGroup)>,
    ) {
        let mut children: Vec<&SectionGroup> = self
            .groups
            .iter()
            .filter(|g| g.parent_id == parent_id)
            .collect();
        children.sort_by_key(|g| (g.order, g.id));
        for child in children {
            if !visited.insert(child.id) {
                continue;
            }
            out.push((depth, child));
            self.dfs_inner(Some(child.id), depth + 1, visited, out);
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Attachments Manager
// ---------------------------------------------------------------------------

#[allow(dead_code)]
pub const MAX_ATTACHMENT_BYTES: u64 = 50 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct NoteAttachment {
    pub id: u64,
    pub filename: String,
    pub safe_filename: String,
    pub original_path: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub added_at: String,
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper
                .as_bytes()
                .get(3)
                .is_some_and(|b| (b'1'..=b'9').contains(b)))
}

/// Sanitizes an attachment filename against path traversal, separators,
/// control characters, Windows reserved device names, and excessive length.
pub fn sanitize_attachment_filename(raw: &str) -> String {
    let basename = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let mut cleaned = String::with_capacity(basename.len());
    for ch in basename.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let cleaned = cleaned.replace("..", "_");
    let cleaned = cleaned.trim_matches(['.', ' ']).to_string();
    let mut safe = if cleaned.is_empty() || cleaned.chars().all(|c| c == '_' || c == '.') {
        "attachment".to_string()
    } else {
        cleaned
    };

    let stem = safe.split('.').next().unwrap_or(&safe);
    if is_windows_reserved_stem(stem) {
        safe = format!("_{safe}");
    }

    if safe.chars().count() > 120 {
        safe = safe.chars().take(120).collect();
    }
    safe
}

#[allow(dead_code)]
pub fn infer_mime_type(filename: &str) -> &'static str {
    let ext = filename
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

#[allow(dead_code)]
pub fn validate_attachment(
    raw_path: &str,
    size_bytes: u64,
    max_bytes: u64,
) -> Result<NoteAttachment, &'static str> {
    if raw_path.trim().is_empty() {
        return Err("Attachment path cannot be empty");
    }
    if size_bytes > max_bytes {
        return Err("Attachment exceeds maximum allowed size");
    }
    let filename = raw_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("attachment")
        .to_string();
    let safe_filename = sanitize_attachment_filename(&filename);
    Ok(NoteAttachment {
        id: vellum_core::next_id(),
        filename,
        mime_type: infer_mime_type(&safe_filename).to_string(),
        safe_filename,
        original_path: raw_path.to_string(),
        size_bytes,
        added_at: vellum_core::now_iso(),
    })
}

// ---------------------------------------------------------------------------
// 5. HTML Export, PDF Export & Markdown Folder Import
// ---------------------------------------------------------------------------

pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_inline_html(spans: &[InlineSpan]) -> String {
    let mut out = String::new();
    for sp in spans {
        match sp {
            InlineSpan::Text(t) => out.push_str(&escape_html(t)),
            InlineSpan::Bold(t) => out.push_str(&format!("<strong>{}</strong>", escape_html(t))),
            InlineSpan::Italic(t) => out.push_str(&format!("<em>{}</em>", escape_html(t))),
            InlineSpan::Code(t) => out.push_str(&format!("<code>{}</code>", escape_html(t))),
            InlineSpan::WikiLink(t) => {
                out.push_str(&format!(
                    "<span class=\"wikilink\">[[{}]]</span>",
                    escape_html(t)
                ));
            }
        }
    }
    out
}

/// Renders a note to self-contained XSS-safe HTML5, optionally embedding an [`InkCanvas`] SVG.
pub fn export_note_html(
    title: &str,
    body: &str,
    tags: &[String],
    ink: Option<&InkCanvas>,
) -> String {
    let mut html = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n\
<style>body{{font-family:Helvetica,Arial,sans-serif;max-width:780px;margin:2rem auto;padding:0 1rem;line-height:1.5;color:#111827;}}\
pre{{background:#f8fafc;border:1px solid #e2e8f0;padding:0.75rem;border-radius:4px;overflow-x:auto;}}\
code{{background:#f1f5f9;padding:0.1rem 0.25rem;border-radius:3px;}}\
table{{border-collapse:collapse;width:100%;margin:1rem 0;}}th,td{{border:1px solid #cbd5e1;padding:0.4rem 0.6rem;text-align:left;}}\
.callout{{border-left:4px solid #7c3aed;background:#f5f3ff;padding:0.5rem 0.9rem;margin:0.75rem 0;}}\
.callout-warning{{border-left-color:#d97706;background:#fffbeb;}}\
.wikilink{{color:#7c3aed;font-weight:500;}}\
.tags{{color:#64748b;font-size:0.9rem;margin-bottom:1rem;}}</style>\n</head>\n<body>\n<h1>{}</h1>\n",
        escape_html(title),
        escape_html(title)
    );
    if !tags.is_empty() {
        let tag_html: Vec<String> = tags
            .iter()
            .map(|t| format!("#{}", escape_html(t)))
            .collect();
        html.push_str(&format!("<p class=\"tags\">{}</p>\n", tag_html.join(" ")));
    }

    for block in parse_note_blocks(body) {
        match block {
            NoteBlock::Heading { level, spans } => {
                let lv = level.clamp(1, 6);
                html.push_str(&format!("<h{lv}>{}</h{lv}>\n", render_inline_html(&spans)));
            }
            NoteBlock::Paragraph { spans } => {
                html.push_str(&format!("<p>{}</p>\n", render_inline_html(&spans)));
            }
            NoteBlock::BulletItem { spans } => {
                html.push_str(&format!(
                    "<ul><li>{}</li></ul>\n",
                    render_inline_html(&spans)
                ));
            }
            NoteBlock::NumberedItem { number, spans } => {
                html.push_str(&format!(
                    "<ol start=\"{number}\"><li>{}</li></ol>\n",
                    render_inline_html(&spans)
                ));
            }
            NoteBlock::ChecklistItem { done, spans } => {
                let checked = if done { " checked" } else { "" };
                html.push_str(&format!(
                    "<p><input type=\"checkbox\" disabled{checked}> {}</p>\n",
                    render_inline_html(&spans)
                ));
            }
            NoteBlock::CodeFence { language, code } => {
                html.push_str(&format!(
                    "<pre><code class=\"lang-{}\">{}</code></pre>\n",
                    escape_html(&language),
                    escape_html(&code)
                ));
            }
            NoteBlock::Callout { kind, lines } => {
                let cls = if kind == CalloutKind::Warning {
                    "callout callout-warning"
                } else {
                    "callout"
                };
                let content: Vec<String> = lines.iter().map(|l| render_inline_html(l)).collect();
                html.push_str(&format!(
                    "<aside class=\"{cls}\"><strong>{}</strong>: {}</aside>\n",
                    kind.label(),
                    content.join("<br>")
                ));
            }
            NoteBlock::Table { headers, rows } => {
                html.push_str("<table><thead><tr>");
                for h in &headers {
                    html.push_str(&format!("<th>{}</th>", render_inline_html(h)));
                }
                html.push_str("</tr></thead><tbody>\n");
                for row in &rows {
                    html.push_str("<tr>");
                    for c in row {
                        html.push_str(&format!("<td>{}</td>", render_inline_html(c)));
                    }
                    html.push_str("</tr>\n");
                }
                html.push_str("</tbody></table>\n");
            }
            NoteBlock::HorizontalRule => html.push_str("<hr>\n"),
        }
    }

    if let Some(canvas) = ink
        && !canvas.strokes.is_empty()
    {
        html.push_str("<section class=\"ink\">\n");
        html.push_str(&canvas.to_svg());
        html.push_str("</section>\n");
    }

    html.push_str("</body>\n</html>\n");
    html
}

/// Exports a note to formatted PDF bytes using the pure-Rust `vellum-pdf` crate.
pub fn export_note_pdf_bytes(
    title: &str,
    body: &str,
    tags: &[String],
) -> vellum_core::Result<Vec<u8>> {
    let page_w = 612.0;
    let page_h = 792.0;
    let margin = 48.0;
    let max_w = page_w - margin * 2.0;
    let bottom_limit = page_h - 56.0;

    let mut pdf = PdfDocument::new(title);
    let mut page = PdfPage::new(page_w, page_h);
    let mut y = 52.0;

    y = page.draw_wrapped_text(
        title,
        margin,
        y,
        max_w,
        PdfFont::HelveticaBold,
        20.0,
        1.25,
        ColorRgba::rgb(15, 23, 42),
    );
    y += 4.0;

    if !tags.is_empty() {
        let tag_line = tags
            .iter()
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(" ");
        y = page.draw_wrapped_text(
            &tag_line,
            margin,
            y,
            max_w,
            PdfFont::HelveticaOblique,
            10.0,
            1.3,
            ColorRgba::rgb(100, 116, 139),
        );
        y += 8.0;
    }

    let push_page_if_needed = |y: &mut f32, page: &mut PdfPage, pdf: &mut PdfDocument| {
        if *y > bottom_limit {
            let finished = std::mem::replace(page, PdfPage::new(page_w, page_h));
            pdf.add_page(finished);
            *y = 52.0;
        }
    };

    for block in parse_note_blocks(body) {
        push_page_if_needed(&mut y, &mut page, &mut pdf);
        match block {
            NoteBlock::Heading { level, spans } => {
                let sz = match level {
                    1 => 16.0,
                    2 => 14.0,
                    _ => 12.0,
                };
                y = page.draw_wrapped_text(
                    &spans_to_plain(&spans),
                    margin,
                    y + 4.0,
                    max_w,
                    PdfFont::HelveticaBold,
                    sz,
                    1.25,
                    ColorRgba::rgb(30, 41, 59),
                );
                y += 4.0;
            }
            NoteBlock::Paragraph { spans } => {
                y = page.draw_wrapped_text(
                    &spans_to_plain(&spans),
                    margin,
                    y,
                    max_w,
                    PdfFont::Helvetica,
                    11.0,
                    1.35,
                    ColorRgba::BLACK,
                );
                y += 6.0;
            }
            NoteBlock::BulletItem { spans } => {
                let line = format!("- {}", spans_to_plain(&spans));
                y = page.draw_wrapped_text(
                    &line,
                    margin + 12.0,
                    y,
                    max_w - 12.0,
                    PdfFont::Helvetica,
                    11.0,
                    1.3,
                    ColorRgba::BLACK,
                );
                y += 2.0;
            }
            NoteBlock::NumberedItem { number, spans } => {
                let line = format!("{number}. {}", spans_to_plain(&spans));
                y = page.draw_wrapped_text(
                    &line,
                    margin + 12.0,
                    y,
                    max_w - 12.0,
                    PdfFont::Helvetica,
                    11.0,
                    1.3,
                    ColorRgba::BLACK,
                );
                y += 2.0;
            }
            NoteBlock::ChecklistItem { done, spans } => {
                let mark = if done { "[x]" } else { "[ ]" };
                let line = format!("{mark} {}", spans_to_plain(&spans));
                y = page.draw_wrapped_text(
                    &line,
                    margin + 12.0,
                    y,
                    max_w - 12.0,
                    PdfFont::Courier,
                    10.5,
                    1.3,
                    ColorRgba::BLACK,
                );
                y += 2.0;
            }
            NoteBlock::CodeFence { code, .. } => {
                y = page.draw_wrapped_text(
                    &code,
                    margin + 10.0,
                    y,
                    max_w - 20.0,
                    PdfFont::Courier,
                    9.5,
                    1.3,
                    ColorRgba::rgb(30, 41, 59),
                );
                y += 6.0;
            }
            NoteBlock::Callout { kind, lines } => {
                let body_txt: Vec<String> = lines.iter().map(|l| spans_to_plain(l)).collect();
                let full = format!("{}: {}", kind.label(), body_txt.join(" "));
                y = page.draw_wrapped_text(
                    &full,
                    margin + 12.0,
                    y,
                    max_w - 12.0,
                    PdfFont::HelveticaOblique,
                    10.5,
                    1.35,
                    ColorRgba::rgb(124, 58, 237),
                );
                y += 6.0;
            }
            NoteBlock::Table { headers, rows } => {
                let hdr_line: Vec<String> = headers.iter().map(|h| spans_to_plain(h)).collect();
                y = page.draw_wrapped_text(
                    &hdr_line.join(" | "),
                    margin,
                    y,
                    max_w,
                    PdfFont::HelveticaBold,
                    10.0,
                    1.25,
                    ColorRgba::BLACK,
                );
                for row in &rows {
                    let cells: Vec<String> = row.iter().map(|c| spans_to_plain(c)).collect();
                    y = page.draw_wrapped_text(
                        &cells.join(" | "),
                        margin,
                        y,
                        max_w,
                        PdfFont::Helvetica,
                        10.0,
                        1.25,
                        ColorRgba::BLACK,
                    );
                }
                y += 6.0;
            }
            NoteBlock::HorizontalRule => {
                page.draw_line(
                    margin,
                    y + 4.0,
                    page_w - margin,
                    y + 4.0,
                    ColorRgba::rgb(203, 213, 225),
                    0.75,
                );
                y += 12.0;
            }
        }
    }

    pdf.add_page(page);
    let total = pdf.pages.len();
    for (idx, p) in pdf.pages.iter_mut().enumerate() {
        p.draw_header_footer(title, "Vellum Note", idx + 1, total);
    }
    pdf.to_bytes()
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct ImportedMarkdownNote {
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
}

/// Reads all `.md` files in `dir` (non-recursive, sorted) into structured note drafts.
#[allow(dead_code)]
pub fn import_markdown_folder(dir: &Path) -> std::io::Result<Vec<ImportedMarkdownNote>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        if p.is_file()
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            paths.push(p);
        }
    }
    paths.sort();

    let mut notes = Vec::new();
    for p in paths {
        let raw = std::fs::read_to_string(&p)?;
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported Note")
            .to_string();
        let mut lines = raw.lines();
        let (title, body) = match lines.next() {
            Some(first) if first.trim_start().starts_with("# ") => {
                let t = first
                    .trim_start()
                    .trim_start_matches("# ")
                    .trim()
                    .to_string();
                let rest: Vec<&str> = lines.collect();
                (
                    if t.is_empty() { stem } else { t },
                    rest.join("\n").trim().to_string(),
                )
            }
            _ => (stem, raw.trim().to_string()),
        };

        let mut tags = Vec::new();
        for token in body.split_whitespace() {
            if let Some(tag) = token.strip_prefix('#') {
                let clean =
                    tag.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
                if !clean.is_empty()
                    && !token.starts_with("##")
                    && !tags.iter().any(|t: &String| t.eq_ignore_ascii_case(clean))
                {
                    tags.push(clean.to_lowercase());
                }
            }
        }
        notes.push(ImportedMarkdownNote { title, body, tags });
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_note_blocks_headings_paragraphs_and_hr() {
        let md = "# Title\n\nFirst line\nsecond line\n\n---\n\n### Sub";
        let blocks = parse_note_blocks(md);
        assert_eq!(blocks.len(), 4);
        assert!(matches!(&blocks[0], NoteBlock::Heading { level: 1, .. }));
        assert_eq!(
            blocks[1],
            NoteBlock::Paragraph {
                spans: vec![InlineSpan::Text("First line second line".into())]
            }
        );
        assert_eq!(blocks[2], NoteBlock::HorizontalRule);
        assert!(matches!(&blocks[3], NoteBlock::Heading { level: 3, .. }));
    }

    #[test]
    fn parse_note_blocks_lists_and_checklists() {
        let md = "- bullet\n1. first\n- [ ] todo\n- [x] done";
        let blocks = parse_note_blocks(md);
        assert_eq!(blocks.len(), 4);
        assert!(matches!(&blocks[0], NoteBlock::BulletItem { .. }));
        assert!(matches!(
            &blocks[1],
            NoteBlock::NumberedItem { number: 1, .. }
        ));
        assert!(matches!(
            &blocks[2],
            NoteBlock::ChecklistItem { done: false, .. }
        ));
        assert!(matches!(
            &blocks[3],
            NoteBlock::ChecklistItem { done: true, .. }
        ));
    }

    #[test]
    fn parse_note_blocks_code_fence_and_unclosed() {
        let md = "```rust\nlet x = 1;\n```\n\n```text\nunclosed";
        let blocks = parse_note_blocks(md);
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            blocks[0],
            NoteBlock::CodeFence {
                language: "rust".into(),
                code: "let x = 1;".into()
            }
        );
        assert_eq!(
            blocks[1],
            NoteBlock::CodeFence {
                language: "text".into(),
                code: "unclosed".into()
            }
        );
    }

    #[test]
    fn parse_note_blocks_callouts_and_tables() {
        let md = "> [!NOTE]\n> Helpful tip\n\n> [!WARNING]\n> Watch out\n\n| A | B |\n|---|---|\n| 1 | 2 |\n| 3 |";
        let blocks = parse_note_blocks(md);
        assert_eq!(blocks.len(), 3);
        assert!(matches!(
            &blocks[0],
            NoteBlock::Callout {
                kind: CalloutKind::Note,
                ..
            }
        ));
        assert!(matches!(
            &blocks[1],
            NoteBlock::Callout {
                kind: CalloutKind::Warning,
                ..
            }
        ));
        if let NoteBlock::Table { headers, rows } = &blocks[2] {
            assert_eq!(headers.len(), 2);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1].len(), 2); // padded ragged row
        } else {
            panic!("expected table block");
        }
    }

    #[test]
    fn parse_inline_spans_bold_italic_code_wikilink() {
        let spans = parse_inline_spans("Hi **bold** *it* `code` [[Page A]] *unclosed");
        assert!(spans.contains(&InlineSpan::Bold("bold".into())));
        assert!(spans.contains(&InlineSpan::Italic("it".into())));
        assert!(spans.contains(&InlineSpan::Code("code".into())));
        assert!(spans.contains(&InlineSpan::WikiLink("Page A".into())));
        assert!(
            spans
                .iter()
                .any(|s| matches!(s, InlineSpan::Text(t) if t.contains("*unclosed")))
        );
    }

    #[test]
    fn ink_canvas_add_erase_undo_redo_and_bbox() {
        let mut canvas = InkCanvas::new(400.0, 300.0);
        assert!(canvas.bounding_box().is_none());

        canvas.add_stroke(InkStroke {
            id: 1,
            color_hex: "#2563eb".into(),
            width: 3.0,
            points: vec![
                InkPoint {
                    x: 10.0,
                    y: 20.0,
                    pressure: 0.5,
                },
                InkPoint {
                    x: 50.0,
                    y: 80.0,
                    pressure: 0.9,
                },
            ],
        });
        let bb = canvas.bounding_box().unwrap();
        assert_eq!(
            (bb.min_x, bb.min_y, bb.max_x, bb.max_y),
            (10.0, 20.0, 50.0, 80.0)
        );

        assert_eq!(canvas.erase_near(200.0, 200.0, 5.0), 0);
        assert_eq!(canvas.erase_near(12.0, 21.0, 5.0), 1);
        assert!(canvas.strokes.is_empty());

        assert!(canvas.undo());
        assert_eq!(canvas.strokes.len(), 1);
        assert!(canvas.redo());
        assert!(canvas.strokes.is_empty());
    }

    #[test]
    fn ink_canvas_svg_export_and_color_escaping() {
        let mut canvas = InkCanvas::new(200.0, 100.0);
        canvas.add_stroke(InkStroke {
            id: 7,
            color_hex: "\"><script>alert(1)</script>".into(),
            width: 2.0,
            points: vec![InkPoint {
                x: 1.0,
                y: 2.0,
                pressure: 1.0,
            }],
        });
        let svg = canvas.to_svg();
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("stroke=\"#111827\""));
        assert!(!svg.contains("<script>"));
    }

    #[test]
    fn ink_canvas_json_roundtrip() {
        let mut canvas = InkCanvas::new(320.0, 240.0);
        canvas.add_stroke(InkStroke {
            id: 42,
            color_hex: "#7c3aed".into(),
            width: 2.5,
            points: vec![
                InkPoint {
                    x: 5.5,
                    y: 6.25,
                    pressure: 0.4,
                },
                InkPoint {
                    x: 15.0,
                    y: 25.0,
                    pressure: 0.8,
                },
            ],
        });
        let json = canvas.to_json();
        let parsed = InkCanvas::from_json(&json).unwrap();
        assert_eq!(parsed.width, canvas.width);
        assert_eq!(parsed.height, canvas.height);
        assert_eq!(parsed.strokes, canvas.strokes);
    }

    #[test]
    fn section_group_tree_crud_flatten_and_cycle_guard() {
        let mut tree = SectionGroupTree::new();
        let work = tree.add_group("Work", None).unwrap();
        let proj = tree.add_group("Projects", Some(work)).unwrap();
        let arch = tree.add_group("Archive", Some(proj)).unwrap();

        assert!(tree.move_group(work, Some(arch)).is_err());
        assert!(tree.move_group(work, Some(work)).is_err());
        assert!(tree.rename_group(proj, "Active Projects").is_ok());

        let flat = tree.flatten_dfs();
        assert_eq!(flat.len(), 3);
        assert_eq!((flat[0].0, flat[0].1.name.as_str()), (0, "Work"));
        assert_eq!((flat[1].0, flat[1].1.name.as_str()), (1, "Active Projects"));
        assert_eq!((flat[2].0, flat[2].1.name.as_str()), (2, "Archive"));
    }

    #[test]
    fn section_group_remove_reparents_children_and_reorder() {
        let mut tree = SectionGroupTree::new();
        let a = tree.add_group("A", None).unwrap();
        let b = tree.add_group("B", None).unwrap();
        let c = tree.add_group("C", Some(a)).unwrap();

        assert!(tree.reorder_group(b, 0));
        assert!(tree.remove_group(a));
        let flat = tree.flatten_dfs();
        assert_eq!(flat.len(), 2);
        assert!(flat.iter().any(|(d, g)| *d == 0 && g.id == c));
        assert_eq!(flat[0].1.id, b);
    }

    #[test]
    fn attachment_filename_sanitization_and_size_guard() {
        assert_eq!(sanitize_attachment_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_attachment_filename("CON.txt"), "_CON.txt");
        assert_eq!(
            sanitize_attachment_filename("bad:name?.pdf"),
            "bad_name_.pdf"
        );
        assert_eq!(sanitize_attachment_filename("..."), "attachment");

        assert!(validate_attachment("report.pdf", 1024, MAX_ATTACHMENT_BYTES).is_ok());
        assert!(
            validate_attachment("huge.bin", MAX_ATTACHMENT_BYTES + 1, MAX_ATTACHMENT_BYTES)
                .is_err()
        );
        assert!(validate_attachment("", 10, MAX_ATTACHMENT_BYTES).is_err());
    }

    #[test]
    fn html_export_escapes_xss_scripts_and_renders_blocks() {
        let mut canvas = InkCanvas::new(100.0, 100.0);
        canvas.add_stroke(InkStroke {
            id: 1,
            color_hex: "#000000".into(),
            width: 1.5,
            points: vec![InkPoint {
                x: 1.0,
                y: 1.0,
                pressure: 1.0,
            }],
        });
        let html = export_note_html(
            "Note <script>x</script>",
            "## H2\n\n<script>alert(1)</script> and [[Target]]\n\n> [!WARNING]\n> Be careful",
            &["safe<tag>".into()],
            Some(&canvas),
        );
        assert!(html.contains("<!DOCTYPE html>"));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(!html.contains("<script>x</script>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("class=\"wikilink\""));
        assert!(html.contains("callout-warning"));
        assert!(html.contains("<svg "));
    }

    #[test]
    fn pdf_export_produces_valid_pdf_header() {
        let bytes = export_note_pdf_bytes(
            "Offline Note",
            "# Section\n\nBody text with **bold**.\n\n- [x] Done\n\n---\n\n> [!NOTE]\n> Keep offline",
            &["rust".into(), "offline".into()],
        )
        .unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4"));
        assert!(bytes.len() > 200);
    }

    #[test]
    fn import_markdown_folder_reads_md_files() {
        let dir =
            std::env::temp_dir().join(format!("vellum_note_md_import_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("01_alpha.md"), "# Alpha\n\nHello #work #rust\n").unwrap();
        std::fs::write(dir.join("ignore.txt"), "not markdown").unwrap();

        let imported = import_markdown_folder(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].title, "Alpha");
        assert!(imported[0].tags.contains(&"work".to_string()));
        assert!(imported[0].tags.contains(&"rust".to_string()));
    }
}
