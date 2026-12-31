//! XSS-safe rich HTML export and basic HTML import for `Document`.

use crate::{DocBlock, DocTable, Document, Paragraph, ParagraphStyle, TextAlign, TextSpan};
use vellum_core::ColorRgba;

/// Escapes text for safe inclusion in HTML element bodies and attribute values.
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

/// Allows only safe hyperlink schemes (`https://`, `http://`, `mailto:`, `#`, `/`).
fn sanitize_href(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("mailto:")
        || trimmed.starts_with('#')
        || trimmed.starts_with('/')
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn color_to_hex(c: ColorRgba) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

fn align_style(align: TextAlign) -> &'static str {
    match align {
        TextAlign::Left => "",
        TextAlign::Center => " style=\"text-align:center;\"",
        TextAlign::Right => " style=\"text-align:right;\"",
        TextAlign::Justify => " style=\"text-align:justify;\"",
    }
}

fn render_inline_text(
    text: &str,
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    color: Option<ColorRgba>,
    hyperlink: Option<&str>,
) -> String {
    let mut inner = escape_html(text).replace('\n', "<br>\n");
    if let Some(c) = color
        && c != ColorRgba::BLACK
    {
        inner = format!(
            "<span style=\"color:{};\">{}</span>",
            color_to_hex(c),
            inner
        );
    }
    if strikethrough {
        inner = format!("<s>{inner}</s>");
    }
    if underline {
        inner = format!("<u>{inner}</u>");
    }
    if italic {
        inner = format!("<em>{inner}</em>");
    }
    if bold {
        inner = format!("<strong>{inner}</strong>");
    }
    if let Some(url) = hyperlink.and_then(sanitize_href) {
        inner = format!("<a href=\"{}\">{inner}</a>", escape_html(&url));
    }
    inner
}

fn render_paragraph_body(p: &Paragraph) -> String {
    if !p.spans.is_empty() {
        let mut out = String::new();
        for sp in &p.spans {
            out.push_str(&render_inline_text(
                &sp.text,
                sp.bold || p.bold,
                sp.italic || p.italic,
                sp.underline || p.underline,
                p.strikethrough,
                sp.color.or(Some(p.color)),
                sp.hyperlink.as_deref().or(p.hyperlink.as_deref()),
            ));
        }
        out
    } else {
        let suppress_heading_bold = matches!(
            p.style,
            ParagraphStyle::Title
                | ParagraphStyle::Heading1
                | ParagraphStyle::Heading2
                | ParagraphStyle::Heading3
        );
        render_inline_text(
            &p.text,
            p.bold && !suppress_heading_bold,
            p.italic && p.style != ParagraphStyle::Quote && p.style != ParagraphStyle::Subtitle,
            p.underline,
            p.strikethrough,
            Some(p.color),
            p.hyperlink.as_deref(),
        )
    }
}

impl Document {
    /// Exports the document as a self-contained, XSS-safe HTML5 string preserving
    /// headings, inline formatting, lists, tables, footnotes, and comments summary.
    pub fn export_html(&self) -> String {
        let mut html = String::with_capacity(2048);
        html.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
        html.push_str(&format!("<title>{}</title>\n", escape_html(&self.title)));
        if !self.author.is_empty() {
            html.push_str(&format!(
                "<meta name=\"author\" content=\"{}\">\n",
                escape_html(&self.author)
            ));
        }
        html.push_str(
            "<style>\
body{font-family:Helvetica,Arial,sans-serif;max-width:820px;margin:2rem auto;padding:0 1.25rem;line-height:1.45;color:#111827;}\
table{border-collapse:collapse;width:100%;margin:1rem 0;}\
th,td{border:1px solid #cbd5e1;padding:0.4rem 0.6rem;text-align:left;}\
th{background:#f1f5f9;font-weight:600;}\
blockquote{border-left:3px solid #94a3b8;margin:0.75rem 0;padding:0.25rem 0.9rem;color:#475569;font-style:italic;}\
pre{background:#f8fafc;border:1px solid #e2e8f0;padding:0.75rem;overflow-x:auto;border-radius:4px;}\
.doc-title{font-size:2rem;margin-bottom:0.25rem;}\
.doc-subtitle{font-size:1.15rem;color:#475569;font-style:italic;margin-top:0;}\
.page-break{border:none;border-top:2px dashed #cbd5e1;margin:2rem 0;}\
.footnotes,.comments{margin-top:2rem;border-top:1px solid #cbd5e1;padding-top:0.75rem;font-size:0.9rem;}\
.resolved{color:#64748b;text-decoration:line-through;}\
</style>\n</head>\n<body>\n",
        );

        if !self.header_text.is_empty() {
            html.push_str(&format!(
                "<header>{}</header>\n",
                escape_html(&self.header_text)
            ));
        }

        let mut list_tag: Option<&'static str> = None;
        let close_list = |out: &mut String, tag: &mut Option<&'static str>| {
            if let Some(t) = tag.take() {
                out.push_str(&format!("</{t}>\n"));
            }
        };

        for block in &self.blocks {
            match block {
                DocBlock::Paragraph(p) => {
                    let body = render_paragraph_body(p);
                    let align = align_style(p.align);
                    match p.style {
                        ParagraphStyle::BulletItem => {
                            if list_tag != Some("ul") {
                                close_list(&mut html, &mut list_tag);
                                html.push_str("<ul>\n");
                                list_tag = Some("ul");
                            }
                            html.push_str(&format!("<li{align}>{body}</li>\n"));
                        }
                        ParagraphStyle::NumberedItem => {
                            if list_tag != Some("ol") {
                                close_list(&mut html, &mut list_tag);
                                html.push_str("<ol>\n");
                                list_tag = Some("ol");
                            }
                            html.push_str(&format!("<li{align}>{body}</li>\n"));
                        }
                        ParagraphStyle::Title => {
                            close_list(&mut html, &mut list_tag);
                            html.push_str(&format!("<h1 class=\"doc-title\"{align}>{body}</h1>\n"));
                        }
                        ParagraphStyle::Subtitle => {
                            close_list(&mut html, &mut list_tag);
                            html.push_str(&format!(
                                "<p class=\"doc-subtitle\"{align}>{body}</p>\n"
                            ));
                        }
                        ParagraphStyle::Heading1 => {
                            close_list(&mut html, &mut list_tag);
                            html.push_str(&format!("<h1{align}>{body}</h1>\n"));
                        }
                        ParagraphStyle::Heading2 => {
                            close_list(&mut html, &mut list_tag);
                            html.push_str(&format!("<h2{align}>{body}</h2>\n"));
                        }
                        ParagraphStyle::Heading3 => {
                            close_list(&mut html, &mut list_tag);
                            html.push_str(&format!("<h3{align}>{body}</h3>\n"));
                        }
                        ParagraphStyle::Quote => {
                            close_list(&mut html, &mut list_tag);
                            html.push_str(&format!("<blockquote{align}>{body}</blockquote>\n"));
                        }
                        ParagraphStyle::Code => {
                            close_list(&mut html, &mut list_tag);
                            html.push_str(&format!(
                                "<pre><code>{}</code></pre>\n",
                                escape_html(&p.effective_text())
                            ));
                        }
                        ParagraphStyle::Normal => {
                            close_list(&mut html, &mut list_tag);
                            html.push_str(&format!("<p{align}>{body}</p>\n"));
                        }
                    }
                }
                DocBlock::Table(t) => {
                    close_list(&mut html, &mut list_tag);
                    if t.rows.is_empty() {
                        continue;
                    }
                    html.push_str("<table>\n");
                    if t.header_row {
                        html.push_str("<thead><tr>");
                        for cell in &t.rows[0] {
                            html.push_str(&format!("<th>{}</th>", escape_html(cell)));
                        }
                        html.push_str("</tr></thead>\n");
                    }
                    let body_rows = if t.header_row && t.rows.len() > 1 {
                        &t.rows[1..]
                    } else if t.header_row {
                        &[]
                    } else {
                        &t.rows[..]
                    };
                    if !body_rows.is_empty() {
                        html.push_str("<tbody>\n");
                        for row in body_rows {
                            html.push_str("<tr>");
                            for cell in row {
                                html.push_str(&format!("<td>{}</td>", escape_html(cell)));
                            }
                            html.push_str("</tr>\n");
                        }
                        html.push_str("</tbody>\n");
                    }
                    html.push_str("</table>\n");
                }
                DocBlock::Image(img) => {
                    close_list(&mut html, &mut list_tag);
                    html.push_str(&format!(
                        "<figure><figcaption>[Image: {}]</figcaption></figure>\n",
                        escape_html(&img.caption)
                    ));
                }
                DocBlock::Chart(chart) => {
                    close_list(&mut html, &mut list_tag);
                    html.push_str(&format!(
                        "<figure class=\"chart\"><figcaption>[Chart: {}]</figcaption></figure>\n",
                        escape_html(&chart.title)
                    ));
                }
                DocBlock::PageBreak => {
                    close_list(&mut html, &mut list_tag);
                    html.push_str("<hr class=\"page-break\">\n");
                }
            }
        }
        close_list(&mut html, &mut list_tag);

        if !self.footnotes.is_empty() {
            html.push_str("<section class=\"footnotes\">\n<h2>Footnotes</h2>\n<ol>\n");
            for note in &self.footnotes {
                html.push_str(&format!(
                    "<li value=\"{}\">{}</li>\n",
                    note.number,
                    escape_html(&note.text)
                ));
            }
            html.push_str("</ol>\n</section>\n");
        }

        if !self.comments.is_empty() {
            html.push_str("<section class=\"comments\">\n<h2>Comments</h2>\n<ul>\n");
            for c in &self.comments {
                let status = if c.resolved { " (resolved)" } else { "" };
                let cls = if c.resolved {
                    " class=\"resolved\""
                } else {
                    ""
                };
                html.push_str(&format!(
                    "<li{cls}><strong>{}</strong> [block {}]{status}: {}",
                    escape_html(&c.author),
                    c.block_index,
                    escape_html(&c.text)
                ));
                if !c.replies.is_empty() {
                    html.push_str("<ul>");
                    for r in &c.replies {
                        html.push_str(&format!(
                            "<li><strong>{}</strong>: {}</li>",
                            escape_html(&r.author),
                            escape_html(&r.text)
                        ));
                    }
                    html.push_str("</ul>");
                }
                html.push_str("</li>\n");
            }
            html.push_str("</ul>\n</section>\n");
        }

        if !self.footer_text.is_empty() {
            html.push_str(&format!(
                "<footer>{}</footer>\n",
                escape_html(&self.footer_text)
            ));
        }
        html.push_str("</body>\n</html>\n");
        html
    }
}

/// Decodes common named and numeric HTML entities.
fn unescape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';') {
            if semi <= 12 {
                let entity = &after[1..semi];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" => Some('\''),
                    "nbsp" => Some(' '),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if entity.starts_with('#') => {
                        entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    rest = &after[semi + 1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

fn extract_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let needle = format!("{name}=");
    let pos = lower.find(&needle)?;
    let val_start = pos + needle.len();
    let rem = attrs[val_start..].trim_start();
    if let Some(stripped) = rem.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some(unescape_html(&stripped[..end]))
    } else if let Some(stripped) = rem.strip_prefix('\'') {
        let end = stripped.find('\'')?;
        Some(unescape_html(&stripped[..end]))
    } else {
        let end = rem
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rem.len());
        Some(unescape_html(&rem[..end]))
    }
}

fn parse_tag(raw_inside: &str) -> (bool, String, &str) {
    let trimmed = raw_inside.trim();
    let (closing, body) = if let Some(s) = trimmed.strip_prefix('/') {
        (true, s.trim())
    } else {
        (false, trimmed)
    };
    let name_end = body
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(body.len());
    let name = body[..name_end].to_ascii_lowercase();
    let attrs = &body[name_end..];
    (closing, name, attrs)
}

struct HtmlImportState {
    cur_para: Option<(ParagraphStyle, Vec<TextSpan>, bool)>,
    bold_depth: usize,
    italic_depth: usize,
    underline_depth: usize,
    strike_depth: usize,
    cur_href: Option<String>,
    cur_cell: Option<String>,
    in_title: bool,
    title_buf: String,
    pre_mode: bool,
}

impl HtmlImportState {
    fn flush_para(&mut self, doc: &mut Document) {
        if let Some((style, spans, strikethrough)) = self.cur_para.take() {
            let text: String = spans.iter().map(|s| s.text.as_str()).collect();
            let mut p = Paragraph::new(text, style);
            if spans
                .iter()
                .any(|s| s.bold || s.italic || s.underline || s.hyperlink.is_some())
            {
                p.spans = spans;
            }
            p.strikethrough = strikethrough;
            doc.blocks.push(DocBlock::Paragraph(p));
        }
    }

    fn push_text(&mut self, text: &str, preserve_newlines: bool) {
        if text.is_empty() {
            return;
        }
        let decoded = unescape_html(text);
        if self.in_title {
            self.title_buf.push_str(&decoded);
            return;
        }
        if let Some(cell) = self.cur_cell.as_mut() {
            cell.push_str(&decoded);
            return;
        }
        if let Some((_, spans, has_strike)) = self.cur_para.as_mut() {
            let chunk = if self.pre_mode || preserve_newlines {
                decoded
            } else {
                decoded.replace('\r', "").replace('\n', " ")
            };
            if chunk.is_empty() {
                return;
            }
            if self.strike_depth > 0 {
                *has_strike = true;
            }
            let bold = self.bold_depth > 0;
            let italic = self.italic_depth > 0;
            let underline = self.underline_depth > 0;
            if let Some(last) = spans.last_mut()
                && last.bold == bold
                && last.italic == italic
                && last.underline == underline
                && last.hyperlink == self.cur_href
            {
                last.text.push_str(&chunk);
            } else {
                spans.push(TextSpan {
                    text: chunk,
                    bold,
                    italic,
                    underline,
                    color: None,
                    font_size_pt: None,
                    hyperlink: self.cur_href.clone(),
                });
            }
        }
    }
}

/// Parses a basic HTML document into a [`Document`].
/// Strips `<script>` and `<style>` blocks safely and preserves headings,
/// paragraphs, inline formatting, lists, tables, and page breaks.
pub fn import_html_basic(html: &str) -> Document {
    let mut doc = Document::new("Imported HTML");
    doc.blocks.clear();

    let mut st = HtmlImportState {
        cur_para: None,
        bold_depth: 0,
        italic_depth: 0,
        underline_depth: 0,
        strike_depth: 0,
        cur_href: None,
        cur_cell: None,
        in_title: false,
        title_buf: String::new(),
        pre_mode: false,
    };
    let mut list_stack: Vec<ParagraphStyle> = Vec::new();
    let mut in_table = false;
    let mut cur_table_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_table_has_header = false;
    let mut cur_row: Option<Vec<String>> = None;
    let mut skip_tag: Option<&'static str> = None;
    let mut in_section_skip = false;

    let mut pos = 0usize;
    while pos < html.len() {
        let Some(rel_lt) = html[pos..].find('<') else {
            if skip_tag.is_none() && !in_section_skip {
                let text = &html[pos..];
                if st.cur_para.is_some() || st.cur_cell.is_some() || st.in_title {
                    st.push_text(text, false);
                } else {
                    let trimmed = unescape_html(text);
                    if !trimmed.trim().is_empty() {
                        doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                            trimmed.trim(),
                            ParagraphStyle::Normal,
                        )));
                    }
                }
            }
            break;
        };

        let lt = pos + rel_lt;
        if lt > pos && skip_tag.is_none() && !in_section_skip {
            let text = &html[pos..lt];
            if st.cur_para.is_some() || st.cur_cell.is_some() || st.in_title {
                st.push_text(text, false);
            }
        }

        let Some(rel_gt) = html[lt + 1..].find('>') else {
            break;
        };
        let gt = lt + 1 + rel_gt;
        let inside = &html[lt + 1..gt];
        pos = gt + 1;

        if inside.starts_with('!') || inside.starts_with('?') {
            continue;
        }

        let (closing, name, attrs) = parse_tag(inside);

        if let Some(skip) = skip_tag {
            if closing && name == skip {
                skip_tag = None;
            }
            continue;
        }

        if name == "section" {
            if closing {
                in_section_skip = false;
            } else if let Some(cls) = extract_attr(attrs, "class")
                && (cls.contains("footnotes") || cls.contains("comments"))
            {
                in_section_skip = true;
            }
            continue;
        }
        if in_section_skip {
            continue;
        }

        match name.as_str() {
            "script" if !closing => skip_tag = Some("script"),
            "style" if !closing => skip_tag = Some("style"),
            "title" => {
                if closing {
                    st.in_title = false;
                    let t = st.title_buf.trim();
                    if !t.is_empty() {
                        doc.title = t.to_string();
                    }
                    st.title_buf.clear();
                } else {
                    st.in_title = true;
                    st.title_buf.clear();
                }
            }
            "h1" | "h2" | "h3" | "p" | "blockquote" | "pre" => {
                if closing {
                    if name == "pre" {
                        st.pre_mode = false;
                    }
                    st.flush_para(&mut doc);
                } else {
                    st.flush_para(&mut doc);
                    let style = match name.as_str() {
                        "h1" => {
                            if extract_attr(attrs, "class").is_some_and(|c| c.contains("doc-title"))
                            {
                                ParagraphStyle::Title
                            } else {
                                ParagraphStyle::Heading1
                            }
                        }
                        "h2" => ParagraphStyle::Heading2,
                        "h3" => ParagraphStyle::Heading3,
                        "blockquote" => ParagraphStyle::Quote,
                        "pre" => {
                            st.pre_mode = true;
                            ParagraphStyle::Code
                        }
                        _ => {
                            if extract_attr(attrs, "class")
                                .is_some_and(|c| c.contains("doc-subtitle"))
                            {
                                ParagraphStyle::Subtitle
                            } else {
                                ParagraphStyle::Normal
                            }
                        }
                    };
                    st.cur_para = Some((style, Vec::new(), st.strike_depth > 0));
                }
            }
            "ul" => {
                if closing {
                    list_stack.pop();
                } else {
                    st.flush_para(&mut doc);
                    list_stack.push(ParagraphStyle::BulletItem);
                }
            }
            "ol" => {
                if closing {
                    list_stack.pop();
                } else {
                    st.flush_para(&mut doc);
                    list_stack.push(ParagraphStyle::NumberedItem);
                }
            }
            "li" => {
                if closing {
                    st.flush_para(&mut doc);
                } else {
                    st.flush_para(&mut doc);
                    let style = list_stack
                        .last()
                        .copied()
                        .unwrap_or(ParagraphStyle::BulletItem);
                    st.cur_para = Some((style, Vec::new(), st.strike_depth > 0));
                }
            }
            "br" => {
                st.push_text("\n", true);
            }
            "hr" => {
                st.flush_para(&mut doc);
                doc.blocks.push(DocBlock::PageBreak);
            }
            "b" | "strong" => {
                if closing {
                    st.bold_depth = st.bold_depth.saturating_sub(1);
                } else {
                    st.bold_depth += 1;
                }
            }
            "i" | "em" => {
                if closing {
                    st.italic_depth = st.italic_depth.saturating_sub(1);
                } else {
                    st.italic_depth += 1;
                }
            }
            "u" => {
                if closing {
                    st.underline_depth = st.underline_depth.saturating_sub(1);
                } else {
                    st.underline_depth += 1;
                }
            }
            "s" | "del" | "strike" => {
                if closing {
                    st.strike_depth = st.strike_depth.saturating_sub(1);
                } else {
                    st.strike_depth += 1;
                }
            }
            "a" => {
                if closing {
                    st.cur_href = None;
                } else {
                    st.cur_href = extract_attr(attrs, "href").and_then(|u| sanitize_href(&u));
                }
            }
            "table" => {
                if closing {
                    if !cur_table_rows.is_empty() {
                        doc.blocks.push(DocBlock::Table(DocTable {
                            rows: std::mem::take(&mut cur_table_rows),
                            header_row: cur_table_has_header,
                        }));
                    }
                    in_table = false;
                    cur_table_has_header = false;
                } else {
                    st.flush_para(&mut doc);
                    in_table = true;
                    cur_table_rows.clear();
                    cur_table_has_header = false;
                }
            }
            "tr" if in_table => {
                if closing {
                    if let Some(row) = cur_row.take()
                        && !row.is_empty()
                    {
                        cur_table_rows.push(row);
                    }
                } else {
                    cur_row = Some(Vec::new());
                }
            }
            "th" | "td" if in_table => {
                if closing {
                    if let (Some(row), Some(cell)) = (cur_row.as_mut(), st.cur_cell.take()) {
                        row.push(cell.trim().to_string());
                    }
                } else {
                    if name == "th" {
                        cur_table_has_header = true;
                    }
                    st.cur_cell = Some(String::new());
                }
            }
            _ => {}
        }
    }

    st.flush_para(&mut doc);
    if doc.blocks.is_empty() {
        doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
            "",
            ParagraphStyle::Normal,
        )));
    }
    doc
}
