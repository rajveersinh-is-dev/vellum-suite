//! Safe import/export codecs for Office Open XML (DOCX, XLSX, PPTX),
//! OpenDocument (ODT, ODS, ODP), RTF, TXT, CSV, SVG, EML, and MBOX.
//!
//! Built on zero-copy `quick-xml 0.43` `&str` events and bounded `zip` reading.
//! Every untrusted archive is validated against path traversal, entry count
//! limits, single-entry byte limits, and total uncompressed size limits.
//! Macros and embedded executables are NEVER executed or extracted.

use quick_xml::Reader;
use quick_xml::escape::unescape;
use quick_xml::events::Event;
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use vellum_core::{
    ColorRgba, MAX_ARCHIVE_ENTRIES, MAX_ARCHIVE_ENTRY_BYTES, MAX_ARCHIVE_TOTAL_BYTES, Result,
    VellumError, csv_escape, csv_parse, validate_archive_member_path,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

// ============================================================================
// Safe ZIP / XML helpers
// ============================================================================

/// Security report generated while inspecting an untrusted Office package.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageAudit {
    pub entry_count: usize,
    pub total_uncompressed_bytes: u64,
    pub has_macros: bool,
    pub warnings: Vec<String>,
}

/// Safely reads an entry from a ZIP archive into UTF-8 text with strict bounds.
fn safe_read_zip_text<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    total_read: &mut u64,
) -> Result<String> {
    validate_archive_member_path(name)?;
    let mut entry = archive
        .by_name(name)
        .map_err(|_| VellumError::NotFound(format!("Archive entry '{name}' not found")))?;
    if entry.size() > MAX_ARCHIVE_ENTRY_BYTES {
        return Err(VellumError::Security(format!(
            "Archive entry '{name}' exceeds max allowed size ({} bytes)",
            entry.size()
        )));
    }
    let cap = (entry.size() as usize).min(1024 * 1024);
    let mut buf = Vec::with_capacity(cap);
    let mut limited = entry.by_ref().take(MAX_ARCHIVE_ENTRY_BYTES + 1);
    limited.read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_ARCHIVE_ENTRY_BYTES {
        return Err(VellumError::Security(format!(
            "Archive entry '{name}' exceeded decompressed size limit"
        )));
    }
    *total_read = total_read.saturating_add(buf.len() as u64);
    if *total_read > MAX_ARCHIVE_TOTAL_BYTES {
        return Err(VellumError::Security(
            "Archive exceeded total uncompressed size limit".into(),
        ));
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn open_safe_zip(bytes: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>> {
    let archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| VellumError::Format(format!("Invalid ZIP/Office archive: {e}")))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(VellumError::Security(format!(
            "Archive contains too many entries ({})",
            archive.len()
        )));
    }
    Ok(archive)
}

/// Audits an untrusted OOXML/ODF package without executing anything.
pub fn audit_office_package(bytes: &[u8]) -> Result<PackageAudit> {
    let mut archive = open_safe_zip(bytes)?;
    let mut audit = PackageAudit {
        entry_count: archive.len(),
        ..Default::default()
    };
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| VellumError::Format(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| VellumError::Format(e.to_string()))?
            .into_owned();
        if let Err(e) = validate_archive_member_path(&name) {
            audit.warnings.push(format!("Blocked unsafe entry: {e}"));
            continue;
        }
        audit.total_uncompressed_bytes =
            audit.total_uncompressed_bytes.saturating_add(entry.size());
        let lower = name.to_ascii_lowercase();
        if lower.contains("vbaproject") || (lower.ends_with(".bin") && lower.contains("macro")) {
            audit.has_macros = true;
            audit
                .warnings
                .push("Macro payload detected and ignored (macros are never executed).".into());
        }
        if lower.ends_with(".exe") || lower.ends_with(".dll") || lower.ends_with(".ps1") {
            audit
                .warnings
                .push(format!("Executable content detected and ignored: {name}"));
        }
    }
    if audit.total_uncompressed_bytes > MAX_ARCHIVE_TOTAL_BYTES {
        return Err(VellumError::Security(
            "Archive total declared size exceeds safety limit".into(),
        ));
    }
    Ok(audit)
}

fn write_zip_entries(entries: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            validate_archive_member_path(name)?;
            writer
                .start_file(*name, opts)
                .map_err(|e| VellumError::Format(e.to_string()))?;
            writer.write_all(data)?;
        }
        writer
            .finish()
            .map_err(|e| VellumError::Format(e.to_string()))?;
    }
    Ok(cursor.into_inner())
}

pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

fn xml_text_unescape(t: &quick_xml::events::BytesText<'_>) -> String {
    let raw = t.xml10_content();
    unescape(&raw)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| raw.into_owned())
}

fn decode_general_ref(gr: &quick_xml::events::BytesRef<'_>) -> String {
    if let Ok(Some(ch)) = gr.resolve_char_ref() {
        return ch.to_string();
    }
    let name = gr.xml10_content();
    match name.as_ref() {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "quot" => "\"".to_string(),
        "apos" => "'".to_string(),
        s => format!("&{s};"),
    }
}

fn local_name(full: &str) -> &str {
    full.rsplit_once(':').map(|(_, l)| l).unwrap_or(full)
}

// ============================================================================
// Rich intermediate document representation (DOCX, ODT, RTF, TXT)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct RichRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub color: Option<ColorRgba>,
    pub font_size_pt: Option<f32>,
    pub hyperlink: Option<String>,
}

impl RichRun {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            bold: false,
            italic: false,
            underline: false,
            color: None,
            font_size_pt: None,
            hyperlink: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlainParagraph {
    pub text: String,
    pub heading_level: Option<u8>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub align: Option<String>,
    pub is_list_item: bool,
    pub runs: Vec<RichRun>,
}

impl PlainParagraph {
    pub fn body(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            heading_level: None,
            bold: false,
            italic: false,
            underline: false,
            align: None,
            is_list_item: false,
            runs: Vec::new(),
        }
    }

    pub fn heading(level: u8, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            heading_level: Some(level),
            bold: true,
            italic: false,
            underline: false,
            align: None,
            is_list_item: false,
            runs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RichDocPackage {
    pub title: Option<String>,
    pub author: Option<String>,
    pub paragraphs: Vec<PlainParagraph>,
    pub tables: Vec<Vec<Vec<String>>>,
    pub header_text: Option<String>,
    pub footer_text: Option<String>,
    pub warnings: Vec<String>,
}

// ============================================================================
// DOCX (WordprocessingML) — paragraphs, styles, runs, tables, metadata, header/footer
// ============================================================================

pub fn export_docx(paragraphs: &[PlainParagraph]) -> Result<Vec<u8>> {
    export_docx_package(&RichDocPackage {
        paragraphs: paragraphs.to_vec(),
        ..Default::default()
    })
}

pub fn export_docx_package(pkg: &RichDocPackage) -> Result<Vec<u8>> {
    let mut body = String::new();
    for p in &pkg.paragraphs {
        body.push_str("<w:p>");
        if p.heading_level.is_some() || p.align.is_some() || p.is_list_item {
            body.push_str("<w:pPr>");
            if let Some(level) = p.heading_level {
                body.push_str(&format!("<w:pStyle w:val=\"Heading{level}\"/>"));
            }
            if p.is_list_item {
                body.push_str("<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr>");
            }
            if let Some(al) = &p.align {
                body.push_str(&format!("<w:jc w:val=\"{}\"/>", xml_escape(al)));
            }
            body.push_str("</w:pPr>");
        }
        if !p.runs.is_empty() {
            for r in &p.runs {
                body.push_str("<w:r>");
                if r.bold
                    || r.italic
                    || r.underline
                    || r.color.is_some()
                    || r.font_size_pt.is_some()
                {
                    body.push_str("<w:rPr>");
                    if r.bold {
                        body.push_str("<w:b/>");
                    }
                    if r.italic {
                        body.push_str("<w:i/>");
                    }
                    if r.underline {
                        body.push_str("<w:u w:val=\"single\"/>");
                    }
                    if let Some(c) = r.color {
                        body.push_str(&format!("<w:color w:val=\"{}\"/>", c.to_hex()));
                    }
                    if let Some(sz) = r.font_size_pt {
                        let half_pts = (sz * 2.0).round() as i32;
                        body.push_str(&format!("<w:sz w:val=\"{half_pts}\"/>"));
                    }
                    body.push_str("</w:rPr>");
                }
                body.push_str(&format!(
                    "<w:t xml:space=\"preserve\">{}</w:t></w:r>",
                    xml_escape(&r.text)
                ));
            }
        } else {
            body.push_str("<w:r>");
            if p.bold || p.italic || p.underline {
                body.push_str("<w:rPr>");
                if p.bold {
                    body.push_str("<w:b/>");
                }
                if p.italic {
                    body.push_str("<w:i/>");
                }
                if p.underline {
                    body.push_str("<w:u w:val=\"single\"/>");
                }
                body.push_str("</w:rPr>");
            }
            body.push_str(&format!(
                "<w:t xml:space=\"preserve\">{}</w:t></w:r>",
                xml_escape(&p.text)
            ));
        }
        body.push_str("</w:p>");
    }

    for tbl in &pkg.tables {
        body.push_str("<w:tbl><w:tblPr><w:tblW w:w=\"0\" w:type=\"auto\"/></w:tblPr>");
        for row in tbl {
            body.push_str("<w:tr>");
            for cell in row {
                body.push_str(&format!(
                    "<w:tc><w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:tc>",
                    xml_escape(cell)
                ));
            }
            body.push_str("</w:tr>");
        }
        body.push_str("</w:tbl>");
    }

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>{body}<w:sectPr/></w:body>
</w:document>"#
    );
    let core_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>{}</dc:title>
  <dc:creator>{}</dc:creator>
</cp:coreProperties>"#,
        xml_escape(pkg.title.as_deref().unwrap_or("")),
        xml_escape(pkg.author.as_deref().unwrap_or("Vellum Suite"))
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
</Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
</Relationships>"#;

    let mut owned: Vec<(String, Vec<u8>)> = vec![
        (
            "[Content_Types].xml".into(),
            content_types.as_bytes().to_vec(),
        ),
        ("_rels/.rels".into(), rels.as_bytes().to_vec()),
        ("word/document.xml".into(), document_xml.into_bytes()),
        ("docProps/core.xml".into(), core_xml.into_bytes()),
    ];
    if let Some(hdr) = &pkg.header_text {
        let hxml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:hdr>"#,
            xml_escape(hdr)
        );
        owned.push(("word/header1.xml".into(), hxml.into_bytes()));
    }
    if let Some(ftr) = &pkg.footer_text {
        let fxml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:ftr>"#,
            xml_escape(ftr)
        );
        owned.push(("word/footer1.xml".into(), fxml.into_bytes()));
    }
    let refs: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    write_zip_entries(&refs)
}

pub fn import_docx(bytes: &[u8]) -> Result<Vec<PlainParagraph>> {
    Ok(import_docx_package(bytes)?.paragraphs)
}

pub fn import_docx_package(bytes: &[u8]) -> Result<RichDocPackage> {
    let audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;
    let mut pkg = RichDocPackage {
        warnings: audit.warnings,
        ..Default::default()
    };

    if let Ok(core_xml) = safe_read_zip_text(&mut archive, "docProps/core.xml", &mut total) {
        let mut r = Reader::from_str(&core_xml);
        let mut cur_tag = String::new();
        loop {
            match r.read_event() {
                Ok(Event::Start(e)) => cur_tag = local_name(e.name().as_ref()).to_string(),
                Ok(Event::Text(t)) => {
                    let s = xml_text_unescape(&t);
                    match cur_tag.as_str() {
                        "title" if !s.trim().is_empty() => pkg.title = Some(s),
                        "creator" if !s.trim().is_empty() => pkg.author = Some(s),
                        _ => {}
                    }
                }
                Ok(Event::End(_)) => cur_tag.clear(),
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }

    if let Ok(hxml) = safe_read_zip_text(&mut archive, "word/header1.xml", &mut total) {
        let txt = extract_xml_text_elements(&hxml, "t");
        if !txt.is_empty() {
            pkg.header_text = Some(txt.join(" "));
        }
    }
    if let Ok(fxml) = safe_read_zip_text(&mut archive, "word/footer1.xml", &mut total) {
        let txt = extract_xml_text_elements(&fxml, "t");
        if !txt.is_empty() {
            pkg.footer_text = Some(txt.join(" "));
        }
    }

    let xml = safe_read_zip_text(&mut archive, "word/document.xml", &mut total)?;
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(false);

    let mut cur_p: Option<PlainParagraph> = None;
    let mut cur_run: Option<RichRun> = None;
    let mut in_text = false;
    let mut in_tbl = false;
    let mut cur_tbl: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();
    let mut in_tc = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qn = e.name();
                let lname = local_name(qn.as_ref());
                match lname {
                    "tbl" => {
                        in_tbl = true;
                        cur_tbl.clear();
                    }
                    "tr" if in_tbl => cur_row.clear(),
                    "tc" if in_tbl => {
                        in_tc = true;
                        cur_cell.clear();
                    }
                    "p" if !in_tbl => cur_p = Some(PlainParagraph::body("")),
                    "r" if !in_tbl => cur_run = Some(RichRun::plain("")),
                    "t" => in_text = true,
                    "numPr" => {
                        if let Some(p) = &mut cur_p {
                            p.is_list_item = true;
                        }
                    }
                    _ => apply_docx_prop(lname, e.attributes().flatten(), &mut cur_p, &mut cur_run),
                }
            }
            Ok(Event::Empty(e)) => {
                let qn = e.name();
                let lname = local_name(qn.as_ref());
                if lname == "br" {
                    if let Some(r) = &mut cur_run {
                        r.text.push('\n');
                    }
                } else {
                    apply_docx_prop(lname, e.attributes().flatten(), &mut cur_p, &mut cur_run);
                }
            }
            Ok(Event::Text(t)) if in_text => {
                let s = xml_text_unescape(&t);
                if in_tc {
                    cur_cell.push_str(&s);
                } else if let Some(r) = &mut cur_run {
                    r.text.push_str(&s);
                } else if let Some(p) = &mut cur_p {
                    p.text.push_str(&s);
                }
            }
            Ok(Event::GeneralRef(gr)) if in_text => {
                let s = decode_general_ref(&gr);
                if in_tc {
                    cur_cell.push_str(&s);
                } else if let Some(r) = &mut cur_run {
                    r.text.push_str(&s);
                } else if let Some(p) = &mut cur_p {
                    p.text.push_str(&s);
                }
            }
            Ok(Event::End(e)) => {
                let qn = e.name();
                let lname = local_name(qn.as_ref());
                match lname {
                    "t" => in_text = false,
                    "r" if !in_tbl => {
                        if let (Some(r), Some(p)) = (cur_run.take(), &mut cur_p) {
                            p.text.push_str(&r.text);
                            if !r.text.is_empty() {
                                p.runs.push(r);
                            }
                        }
                    }
                    "p" if !in_tbl => {
                        if let Some(p) = cur_p.take() {
                            pkg.paragraphs.push(p);
                        }
                    }
                    "tc" if in_tbl => {
                        in_tc = false;
                        cur_row.push(std::mem::take(&mut cur_cell));
                    }
                    "tr" if in_tbl => cur_tbl.push(std::mem::take(&mut cur_row)),
                    "tbl" if in_tbl => {
                        in_tbl = false;
                        pkg.tables.push(std::mem::take(&mut cur_tbl));
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(VellumError::Format(format!("DOCX XML parse error: {e}"))),
            _ => {}
        }
    }
    Ok(pkg)
}

fn apply_docx_prop<'a>(
    lname: &str,
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
    cur_p: &mut Option<PlainParagraph>,
    cur_run: &mut Option<RichRun>,
) {
    match lname {
        "pStyle" => {
            if let Some(p) = cur_p {
                for attr in attrs {
                    if let Some(num) = attr
                        .value
                        .strip_prefix("Heading")
                        .and_then(|s| s.parse::<u8>().ok())
                    {
                        p.heading_level = Some(num);
                        p.bold = true;
                    }
                }
            }
        }
        "jc" => {
            if let Some(p) = cur_p {
                for attr in attrs {
                    if local_name(attr.key.as_ref()) == "val" {
                        p.align = Some(attr.value.into_owned());
                    }
                }
            }
        }
        "b" => {
            if let Some(r) = cur_run {
                r.bold = true;
            }
            if let Some(p) = cur_p {
                p.bold = true;
            }
        }
        "i" => {
            if let Some(r) = cur_run {
                r.italic = true;
            }
            if let Some(p) = cur_p {
                p.italic = true;
            }
        }
        "u" => {
            if let Some(r) = cur_run {
                r.underline = true;
            }
            if let Some(p) = cur_p {
                p.underline = true;
            }
        }
        "color" => {
            if let Some(r) = cur_run {
                for attr in attrs {
                    if local_name(attr.key.as_ref()) == "val" {
                        r.color = ColorRgba::from_hex(&attr.value);
                    }
                }
            }
        }
        "sz" => {
            if let Some(r) = cur_run {
                for attr in attrs {
                    if local_name(attr.key.as_ref()) == "val" {
                        if let Ok(hp) = attr.value.parse::<f32>() {
                            r.font_size_pt = Some(hp / 2.0);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn extract_xml_text_elements(xml: &str, target_local: &str) -> Vec<String> {
    let mut r = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut in_target = false;
    let mut cur = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) if local_name(e.name().as_ref()) == target_local => {
                in_target = true;
                cur.clear();
            }
            Ok(Event::Text(t)) if in_target => cur.push_str(&xml_text_unescape(&t)),
            Ok(Event::GeneralRef(gr)) if in_target => cur.push_str(&decode_general_ref(&gr)),
            Ok(Event::End(e)) if local_name(e.name().as_ref()) == target_local => {
                in_target = false;
                let s = cur.trim().to_string();
                if !s.is_empty() {
                    out.push(s);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

// ============================================================================
// ODT (OpenDocument Text)
// ============================================================================

pub fn export_odt(paragraphs: &[PlainParagraph]) -> Result<Vec<u8>> {
    let mut body = String::new();
    for p in paragraphs {
        if let Some(lvl) = p.heading_level {
            body.push_str(&format!(
                "<text:h text:outline-level=\"{lvl}\">{}</text:h>",
                xml_escape(&p.text)
            ));
        } else {
            body.push_str(&format!("<text:p>{}</text:p>", xml_escape(&p.text)));
        }
    }
    let content_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3">
  <office:body><office:text>{body}</office:text></office:body>
</office:document-content>"#
    );
    let manifest = r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
</manifest:manifest>"#;

    write_zip_entries(&[
        ("mimetype", b"application/vnd.oasis.opendocument.text"),
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("content.xml", content_xml.as_bytes()),
    ])
}

pub fn import_odt(bytes: &[u8]) -> Result<Vec<PlainParagraph>> {
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;
    let xml = safe_read_zip_text(&mut archive, "content.xml", &mut total)?;
    let mut reader = Reader::from_str(&xml);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_heading: Option<u8> = None;
    let mut in_block = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qn = e.name();
                let n = qn.as_ref();
                if n == "text:p" {
                    in_block = true;
                    cur.clear();
                    cur_heading = None;
                } else if n == "text:h" {
                    in_block = true;
                    cur.clear();
                    cur_heading = Some(1);
                    for a in e.attributes().flatten() {
                        if a.key.as_ref().ends_with("outline-level") {
                            if let Ok(lvl) = a.value.parse::<u8>() {
                                cur_heading = Some(lvl);
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(t)) if in_block => cur.push_str(&xml_text_unescape(&t)),
            Ok(Event::GeneralRef(gr)) if in_block => cur.push_str(&decode_general_ref(&gr)),
            Ok(Event::End(e)) => {
                let qn = e.name();
                let n = qn.as_ref();
                if (n == "text:p" || n == "text:h") && in_block {
                    in_block = false;
                    let mut p = PlainParagraph::body(std::mem::take(&mut cur));
                    p.heading_level = cur_heading;
                    p.bold = cur_heading.is_some();
                    out.push(p);
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(VellumError::Format(format!("ODT XML parse error: {e}"))),
            _ => {}
        }
    }
    Ok(out)
}

// ============================================================================
// RTF / TXT
// ============================================================================

pub fn export_rtf(paragraphs: &[PlainParagraph]) -> String {
    let mut out = String::from("{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0 Helvetica;}}\n");
    for p in paragraphs {
        if p.bold {
            out.push_str("\\b ");
        }
        if p.italic {
            out.push_str("\\i ");
        }
        if p.underline {
            out.push_str("\\ul ");
        }
        for c in p.text.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '{' => out.push_str("\\{"),
                '}' => out.push_str("\\}"),
                '\n' => out.push_str("\\line "),
                c if c.is_ascii() => out.push(c),
                _ => out.push_str(&format!("\\u{}?", c as i32)),
            }
        }
        if p.underline {
            out.push_str("\\ulnone ");
        }
        if p.italic {
            out.push_str("\\i0 ");
        }
        if p.bold {
            out.push_str("\\b0 ");
        }
        out.push_str("\\par\n");
    }
    out.push('}');
    out
}

pub fn import_rtf(rtf: &str) -> Vec<PlainParagraph> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = rtf.chars().peekable();
    let mut depth = 0i32;

    while let Some(c) = chars.next() {
        match c {
            '{' => depth += 1,
            '}' => depth = (depth - 1).max(0),
            '\\' => {
                let mut cmd = String::new();
                while let Some(&nc) = chars.peek() {
                    if nc.is_ascii_alphabetic() {
                        cmd.push(nc);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if cmd.is_empty() {
                    if let Some(esc) = chars.next() {
                        if matches!(esc, '\\' | '{' | '}') {
                            cur.push(esc);
                        }
                    }
                } else {
                    while let Some(&nc) = chars.peek() {
                        if nc.is_ascii_digit() || nc == '-' {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if chars.peek() == Some(&' ') {
                        chars.next();
                    }
                    if cmd == "par" {
                        let text = cur.trim().to_string();
                        if !text.is_empty() {
                            out.push(PlainParagraph::body(text));
                        }
                        cur.clear();
                    } else if cmd == "line" {
                        cur.push('\n');
                    }
                }
            }
            '\r' | '\n' => {}
            _ if depth <= 1 => cur.push(c),
            _ => {}
        }
    }
    if !cur.trim().is_empty() {
        out.push(PlainParagraph::body(cur.trim()));
    }
    out
}

// ============================================================================
// XLSX (SpreadsheetML) + ODS (OpenDocument Spreadsheet) + CSV
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct SheetData {
    pub name: String,
    pub rows: Vec<Vec<String>>,
}

fn col_to_a1(col: usize) -> String {
    let mut n = col + 1;
    let mut s = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        s.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    s
}

pub fn export_xlsx(sheets: &[SheetData]) -> Result<Vec<u8>> {
    let mut owned_files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut sheet_xml_refs = String::new();
    let mut rels_xml = String::new();
    let mut ct_overrides = String::new();

    for (i, sheet) in sheets.iter().enumerate() {
        let idx = i + 1;
        sheet_xml_refs.push_str(&format!(
            "<sheet name=\"{}\" sheetId=\"{idx}\" r:id=\"rId{idx}\"/>",
            xml_escape(&sheet.name)
        ));
        rels_xml.push_str(&format!(
            "<Relationship Id=\"rId{idx}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{idx}.xml\"/>"
        ));
        ct_overrides.push_str(&format!(
            "<Override PartName=\"/xl/worksheets/sheet{idx}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        ));

        let mut rows_xml = String::new();
        for (r, row) in sheet.rows.iter().enumerate() {
            let rn = r + 1;
            rows_xml.push_str(&format!("<row r=\"{rn}\">"));
            for (c, val) in row.iter().enumerate() {
                if val.is_empty() {
                    continue;
                }
                let addr = format!("{}{rn}", col_to_a1(c));
                if let Some(formula) = val.strip_prefix('=') {
                    rows_xml.push_str(&format!(
                        "<c r=\"{addr}\"><f>{}</f></c>",
                        xml_escape(formula)
                    ));
                } else if val.trim().parse::<f64>().is_ok() {
                    rows_xml.push_str(&format!("<c r=\"{addr}\"><v>{}</v></c>", val.trim()));
                } else if val.eq_ignore_ascii_case("TRUE") || val.eq_ignore_ascii_case("FALSE") {
                    let b = if val.eq_ignore_ascii_case("TRUE") {
                        "1"
                    } else {
                        "0"
                    };
                    rows_xml.push_str(&format!("<c r=\"{addr}\" t=\"b\"><v>{b}</v></c>"));
                } else {
                    rows_xml.push_str(&format!(
                        "<c r=\"{addr}\" t=\"inlineStr\"><is><t>{}</t></is></c>",
                        xml_escape(val)
                    ));
                }
            }
            rows_xml.push_str("</row>");
        }
        let s_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{rows_xml}</sheetData></worksheet>"#
        );
        owned_files.push((format!("xl/worksheets/sheet{idx}.xml"), s_xml.into_bytes()));
    }

    let wb = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheet_xml_refs}</sheets></workbook>"#
    );
    let wb_rels = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels_xml}</Relationships>"#
    );
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;
    let ct = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  {ct_overrides}
</Types>"#
    );

    owned_files.push(("[Content_Types].xml".into(), ct.into_bytes()));
    owned_files.push(("_rels/.rels".into(), root_rels.as_bytes().to_vec()));
    owned_files.push(("xl/workbook.xml".into(), wb.into_bytes()));
    owned_files.push(("xl/_rels/workbook.xml.rels".into(), wb_rels.into_bytes()));

    let refs: Vec<(&str, &[u8])> = owned_files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    write_zip_entries(&refs)
}

pub fn import_xlsx(bytes: &[u8]) -> Result<Vec<SheetData>> {
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;

    let shared_strings: Vec<String> =
        match safe_read_zip_text(&mut archive, "xl/sharedStrings.xml", &mut total) {
            Ok(xml) => {
                let mut r = Reader::from_str(&xml);
                let mut list = Vec::new();
                let mut cur = String::new();
                let mut in_t = false;
                let mut in_si = false;
                loop {
                    match r.read_event() {
                        Ok(Event::Start(e)) => {
                            let qn = e.name();
                            let n = local_name(qn.as_ref());
                            if n == "si" {
                                in_si = true;
                                cur.clear();
                            } else if n == "t" {
                                in_t = true;
                            }
                        }
                        Ok(Event::Text(t)) if in_t && in_si => {
                            cur.push_str(&xml_text_unescape(&t));
                        }
                        Ok(Event::GeneralRef(gr)) if in_t && in_si => {
                            cur.push_str(&decode_general_ref(&gr));
                        }
                        Ok(Event::End(e)) => {
                            let qn = e.name();
                            let n = local_name(qn.as_ref());
                            if n == "t" {
                                in_t = false;
                            } else if n == "si" {
                                in_si = false;
                                list.push(std::mem::take(&mut cur));
                            }
                        }
                        Ok(Event::Eof) | Err(_) => break,
                        _ => {}
                    }
                }
                list
            }
            Err(_) => Vec::new(),
        };

    let mut sheet_names = Vec::new();
    if let Ok(wb_xml) = safe_read_zip_text(&mut archive, "xl/workbook.xml", &mut total) {
        let mut r = Reader::from_str(&wb_xml);
        loop {
            match r.read_event() {
                Ok(Event::Empty(e)) | Ok(Event::Start(e))
                    if local_name(e.name().as_ref()) == "sheet" =>
                {
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == "name" {
                            sheet_names.push(a.value.into_owned());
                        }
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }

    let mut sheets = Vec::new();
    let count = sheet_names.len().max(1);
    for i in 0..count {
        let path = format!("xl/worksheets/sheet{}.xml", i + 1);
        let Ok(xml) = safe_read_zip_text(&mut archive, &path, &mut total) else {
            continue;
        };
        let mut r = Reader::from_str(&xml);
        let mut cells: BTreeMap<(usize, usize), String> = BTreeMap::new();
        let mut max_r = 0usize;
        let mut max_c = 0usize;
        let mut cur_addr = String::new();
        let mut cur_type = String::new();
        let mut cur_val = String::new();
        let mut cur_formula: Option<String> = None;
        let mut in_v = false;
        let mut in_t = false;
        let mut in_f = false;

        loop {
            match r.read_event() {
                Ok(Event::Start(e)) => {
                    let qn = e.name();
                    let n = local_name(qn.as_ref());
                    if n == "c" {
                        cur_addr.clear();
                        cur_type.clear();
                        cur_val.clear();
                        cur_formula = None;
                        for a in e.attributes().flatten() {
                            match a.key.as_ref() {
                                "r" => cur_addr = a.value.into_owned(),
                                "t" => cur_type = a.value.into_owned(),
                                _ => {}
                            }
                        }
                    } else if n == "v" {
                        in_v = true;
                    } else if n == "t" {
                        in_t = true;
                    } else if n == "f" {
                        in_f = true;
                    }
                }
                Ok(Event::Text(t)) if in_v || in_t || in_f => {
                    let s = xml_text_unescape(&t);
                    if in_f {
                        cur_formula = Some(format!("={s}"));
                    } else {
                        cur_val.push_str(&s);
                    }
                }
                Ok(Event::GeneralRef(gr)) if in_v || in_t || in_f => {
                    let s = decode_general_ref(&gr);
                    if in_f {
                        cur_formula.get_or_insert_with(|| "=".into()).push_str(&s);
                    } else {
                        cur_val.push_str(&s);
                    }
                }
                Ok(Event::End(e)) => {
                    let qn = e.name();
                    let n = local_name(qn.as_ref());
                    if n == "v" {
                        in_v = false;
                    } else if n == "t" {
                        in_t = false;
                    } else if n == "f" {
                        in_f = false;
                    } else if n == "c" {
                        if let Some((row, col)) = parse_a1(&cur_addr) {
                            let final_val = if let Some(f) = cur_formula.take() {
                                f
                            } else if cur_type == "s" {
                                cur_val
                                    .trim()
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|idx| shared_strings.get(idx).cloned())
                                    .unwrap_or_else(|| cur_val.clone())
                            } else if cur_type == "b" {
                                if cur_val.trim() == "1" {
                                    "TRUE".into()
                                } else {
                                    "FALSE".into()
                                }
                            } else {
                                cur_val.clone()
                            };
                            max_r = max_r.max(row);
                            max_c = max_c.max(col);
                            cells.insert((row, col), final_val);
                        }
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }

        let mut rows = vec![vec![String::new(); max_c + 1]; max_r + 1];
        for ((rr, cc), v) in cells {
            rows[rr][cc] = v;
        }
        sheets.push(SheetData {
            name: sheet_names
                .get(i)
                .cloned()
                .unwrap_or_else(|| format!("Sheet{}", i + 1)),
            rows,
        });
    }
    Ok(sheets)
}

pub fn export_ods(sheets: &[SheetData]) -> Result<Vec<u8>> {
    let mut tables = String::new();
    for s in sheets {
        tables.push_str(&format!(
            "<table:table table:name=\"{}\">",
            xml_escape(&s.name)
        ));
        for row in &s.rows {
            tables.push_str("<table:table-row>");
            for cell in row {
                if cell.is_empty() {
                    tables.push_str("<table:table-cell/>");
                } else if let Ok(n) = cell.trim().parse::<f64>() {
                    tables.push_str(&format!(
                        "<table:table-cell office:value-type=\"float\" office:value=\"{n}\"><text:p>{}</text:p></table:table-cell>",
                        xml_escape(cell)
                    ));
                } else {
                    tables.push_str(&format!(
                        "<table:table-cell office:value-type=\"string\"><text:p>{}</text:p></table:table-cell>",
                        xml_escape(cell)
                    ));
                }
            }
            tables.push_str("</table:table-row>");
        }
        tables.push_str("</table:table>");
    }
    let content_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3">
  <office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body>
</office:document-content>"#
    );
    let manifest = r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
</manifest:manifest>"#;
    write_zip_entries(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("content.xml", content_xml.as_bytes()),
    ])
}

pub fn import_ods(bytes: &[u8]) -> Result<Vec<SheetData>> {
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;
    let xml = safe_read_zip_text(&mut archive, "content.xml", &mut total)?;
    let mut r = Reader::from_str(&xml);
    let mut sheets = Vec::new();
    let mut cur_sheet: Option<SheetData> = None;
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();
    let mut in_p = false;

    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                "table:table" => {
                    let mut name = format!("Sheet{}", sheets.len() + 1);
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == "table:name" {
                            name = a.value.into_owned();
                        }
                    }
                    cur_sheet = Some(SheetData {
                        name,
                        rows: Vec::new(),
                    });
                }
                "table:table-row" => cur_row.clear(),
                "table:table-cell" => cur_cell.clear(),
                "text:p" => in_p = true,
                _ => {}
            },
            Ok(Event::Empty(e)) if e.name().as_ref() == "table:table-cell" => {
                cur_row.push(String::new());
            }
            Ok(Event::Text(t)) if in_p => cur_cell.push_str(&xml_text_unescape(&t)),
            Ok(Event::GeneralRef(gr)) if in_p => cur_cell.push_str(&decode_general_ref(&gr)),
            Ok(Event::End(e)) => match e.name().as_ref() {
                "text:p" => in_p = false,
                "table:table-cell" => cur_row.push(std::mem::take(&mut cur_cell)),
                "table:table-row" => {
                    if let Some(s) = &mut cur_sheet {
                        s.rows.push(std::mem::take(&mut cur_row));
                    }
                }
                "table:table" => {
                    if let Some(s) = cur_sheet.take() {
                        sheets.push(s);
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => return Err(VellumError::Format(format!("ODS XML parse error: {e}"))),
            _ => {}
        }
    }
    Ok(sheets)
}

fn parse_a1(addr: &str) -> Option<(usize, usize)> {
    let mut col = 0usize;
    let mut row_str = String::new();
    let mut saw_col = false;
    for ch in addr.chars() {
        if ch.is_ascii_alphabetic() {
            saw_col = true;
            col = col * 26 + (ch.to_ascii_uppercase() as usize - b'A' as usize + 1);
        } else if ch.is_ascii_digit() {
            row_str.push(ch);
        }
    }
    if !saw_col || row_str.is_empty() {
        return None;
    }
    let row = row_str.parse::<usize>().ok()?.checked_sub(1)?;
    Some((row, col.checked_sub(1)?))
}

pub fn export_csv(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|r| {
            r.iter()
                .map(|c| csv_escape(c))
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn import_csv(text: &str) -> Vec<Vec<String>> {
    csv_parse(text)
}

// ============================================================================
// PPTX (PresentationML) & ODP (OpenDocument Presentation) with speaker notes
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlideTextData {
    pub title: String,
    pub bullets: Vec<String>,
    pub notes: String,
}

pub fn export_pptx(slides: &[SlideTextData]) -> Result<Vec<u8>> {
    let mut owned: Vec<(String, Vec<u8>)> = Vec::new();
    let mut sld_ids = String::new();
    let mut pres_rels = String::new();
    let mut overrides = String::new();

    for (i, slide) in slides.iter().enumerate() {
        let idx = i + 1;
        sld_ids.push_str(&format!(
            "<p:sldId id=\"{}\" r:id=\"rId{idx}\"/>",
            255 + idx
        ));
        pres_rels.push_str(&format!(
            "<Relationship Id=\"rId{idx}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{idx}.xml\"/>"
        ));
        overrides.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{idx}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>"
        ));

        let mut body_ps = String::new();
        for b in &slide.bullets {
            body_ps.push_str(&format!(
                "<a:p><a:r><a:t>{}</a:t></a:r></a:p>",
                xml_escape(b)
            ));
        }
        let s_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld><p:spTree>
    <p:sp><p:txBody><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp>
    <p:sp><p:txBody>{body_ps}</p:txBody></p:sp>
  </p:spTree></p:cSld>
</p:sld>"#,
            xml_escape(&slide.title)
        );
        owned.push((format!("ppt/slides/slide{idx}.xml"), s_xml.into_bytes()));

        if !slide.notes.is_empty() {
            let n_xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:notes>"#,
                xml_escape(&slide.notes)
            );
            owned.push((
                format!("ppt/notesSlides/notesSlide{idx}.xml"),
                n_xml.into_bytes(),
            ));
            overrides.push_str(&format!(
                "<Override PartName=\"/ppt/notesSlides/notesSlide{idx}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml\"/>"
            ));
        }
    }

    let pres = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>{sld_ids}</p:sldIdLst>
</p:presentation>"#
    );
    let p_rels = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{pres_rels}</Relationships>"#
    );
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>
</Relationships>"#;
    let ct = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
  {overrides}
</Types>"#
    );
    owned.push(("[Content_Types].xml".into(), ct.into_bytes()));
    owned.push(("_rels/.rels".into(), root_rels.as_bytes().to_vec()));
    owned.push(("ppt/presentation.xml".into(), pres.into_bytes()));
    owned.push((
        "ppt/_rels/presentation.xml.rels".into(),
        p_rels.into_bytes(),
    ));

    let refs: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    write_zip_entries(&refs)
}

pub fn import_pptx(bytes: &[u8]) -> Result<Vec<SlideTextData>> {
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;
    let mut slides = Vec::new();
    for idx in 1..=512 {
        let path = format!("ppt/slides/slide{idx}.xml");
        let Ok(xml) = safe_read_zip_text(&mut archive, &path, &mut total) else {
            break;
        };
        let mut texts = extract_xml_text_elements(&xml, "t");
        let title = if texts.is_empty() {
            format!("Slide {idx}")
        } else {
            texts.remove(0)
        };
        let notes = safe_read_zip_text(
            &mut archive,
            &format!("ppt/notesSlides/notesSlide{idx}.xml"),
            &mut total,
        )
        .map(|nx| extract_xml_text_elements(&nx, "t").join("\n"))
        .unwrap_or_default();

        slides.push(SlideTextData {
            title,
            bullets: texts,
            notes,
        });
    }
    Ok(slides)
}

pub fn export_odp(slides: &[SlideTextData]) -> Result<Vec<u8>> {
    let mut pages = String::new();
    for (i, s) in slides.iter().enumerate() {
        pages.push_str(&format!("<draw:page draw:name=\"page{}\">", i + 1));
        pages.push_str(&format!(
            "<draw:frame presentation:class=\"title\"><draw:text-box><text:p>{}</text:p></draw:text-box></draw:frame>",
            xml_escape(&s.title)
        ));
        let mut body = String::new();
        for b in &s.bullets {
            body.push_str(&format!("<text:p>{}</text:p>", xml_escape(b)));
        }
        pages.push_str(&format!(
            "<draw:frame presentation:class=\"outline\"><draw:text-box>{body}</draw:text-box></draw:frame>"
        ));
        if !s.notes.is_empty() {
            pages.push_str(&format!(
                "<presentation:notes><draw:frame><draw:text-box><text:p>{}</text:p></draw:text-box></draw:frame></presentation:notes>",
                xml_escape(&s.notes)
            ));
        }
        pages.push_str("</draw:page>");
    }
    let content_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3">
  <office:body><office:presentation>{pages}</office:presentation></office:body>
</office:document-content>"#
    );
    let manifest = r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.presentation"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
</manifest:manifest>"#;
    write_zip_entries(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.presentation",
        ),
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("content.xml", content_xml.as_bytes()),
    ])
}

pub fn import_odp(bytes: &[u8]) -> Result<Vec<SlideTextData>> {
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;
    let xml = safe_read_zip_text(&mut archive, "content.xml", &mut total)?;
    let mut r = Reader::from_str(&xml);
    let mut slides = Vec::new();
    let mut cur_texts: Vec<String> = Vec::new();
    let mut cur_notes: Vec<String> = Vec::new();
    let mut in_notes = false;
    let mut in_p = false;
    let mut cur = String::new();

    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                "draw:page" => {
                    cur_texts.clear();
                    cur_notes.clear();
                }
                "presentation:notes" => in_notes = true,
                "text:p" => {
                    in_p = true;
                    cur.clear();
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_p => cur.push_str(&xml_text_unescape(&t)),
            Ok(Event::GeneralRef(gr)) if in_p => cur.push_str(&decode_general_ref(&gr)),
            Ok(Event::End(e)) => match e.name().as_ref() {
                "text:p" => {
                    in_p = false;
                    let s = cur.trim().to_string();
                    if !s.is_empty() {
                        if in_notes {
                            cur_notes.push(s);
                        } else {
                            cur_texts.push(s);
                        }
                    }
                }
                "presentation:notes" => in_notes = false,
                "draw:page" => {
                    let title = if cur_texts.is_empty() {
                        format!("Slide {}", slides.len() + 1)
                    } else {
                        cur_texts.remove(0)
                    };
                    slides.push(SlideTextData {
                        title,
                        bullets: std::mem::take(&mut cur_texts),
                        notes: cur_notes.join("\n"),
                    });
                    cur_notes.clear();
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => return Err(VellumError::Format(format!("ODP XML parse error: {e}"))),
            _ => {}
        }
    }
    Ok(slides)
}

// ============================================================================
// SVG Export + Basic Import
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum SvgElement {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        fill: Option<String>,
        stroke: Option<String>,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke: Option<String>,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
    },
}

pub fn svg_document(width: f32, height: f32, body: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">\n{body}\n</svg>\n"
    )
}

pub fn parse_svg_elements(svg: &str) -> Vec<SvgElement> {
    let mut r = Reader::from_str(svg);
    let mut out = Vec::new();
    let mut in_text = false;
    let mut tx = 0.0f32;
    let mut ty = 0.0f32;
    let mut tbuf = String::new();

    loop {
        match r.read_event() {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                let qn = e.name();
                let n = local_name(qn.as_ref());
                match n {
                    "rect" => {
                        let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 100.0, 40.0);
                        let (mut fill, mut stroke) = (None, None);
                        for a in e.attributes().flatten() {
                            match a.key.as_ref() {
                                "x" => x = a.value.parse().unwrap_or(0.0),
                                "y" => y = a.value.parse().unwrap_or(0.0),
                                "width" => w = a.value.parse().unwrap_or(100.0),
                                "height" => h = a.value.parse().unwrap_or(40.0),
                                "fill" => fill = Some(a.value.into_owned()),
                                "stroke" => stroke = Some(a.value.into_owned()),
                                _ => {}
                            }
                        }
                        out.push(SvgElement::Rect {
                            x,
                            y,
                            w,
                            h,
                            fill,
                            stroke,
                        });
                    }
                    "line" => {
                        let (mut x1, mut y1, mut x2, mut y2) = (0.0, 0.0, 0.0, 0.0);
                        let mut stroke = None;
                        for a in e.attributes().flatten() {
                            match a.key.as_ref() {
                                "x1" => x1 = a.value.parse().unwrap_or(0.0),
                                "y1" => y1 = a.value.parse().unwrap_or(0.0),
                                "x2" => x2 = a.value.parse().unwrap_or(0.0),
                                "y2" => y2 = a.value.parse().unwrap_or(0.0),
                                "stroke" => stroke = Some(a.value.into_owned()),
                                _ => {}
                            }
                        }
                        out.push(SvgElement::Line {
                            x1,
                            y1,
                            x2,
                            y2,
                            stroke,
                        });
                    }
                    "text" => {
                        in_text = true;
                        tbuf.clear();
                        tx = 0.0;
                        ty = 0.0;
                        for a in e.attributes().flatten() {
                            match a.key.as_ref() {
                                "x" => tx = a.value.parse().unwrap_or(0.0),
                                "y" => ty = a.value.parse().unwrap_or(0.0),
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) if in_text => tbuf.push_str(&xml_text_unescape(&t)),
            Ok(Event::GeneralRef(gr)) if in_text => tbuf.push_str(&decode_general_ref(&gr)),
            Ok(Event::End(e)) if local_name(e.name().as_ref()) == "text" => {
                in_text = false;
                let s = tbuf.trim().to_string();
                if !s.is_empty() {
                    out.push(SvgElement::Text {
                        x: tx,
                        y: ty,
                        text: s,
                    });
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

// ============================================================================
// EML (RFC 5322) & MBOX codecs for Vellum Mail
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailRecord {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub date: String,
    pub message_id: String,
    pub body: String,
    pub attachments: Vec<String>,
}

pub fn export_eml(msg: &EmailRecord) -> String {
    let mut out = String::new();
    out.push_str(&format!("From: {}\r\n", msg.from));
    out.push_str(&format!("To: {}\r\n", msg.to));
    out.push_str(&format!("Subject: {}\r\n", msg.subject));
    out.push_str(&format!("Date: {}\r\n", msg.date));
    if !msg.message_id.is_empty() {
        out.push_str(&format!("Message-ID: {}\r\n", msg.message_id));
    }
    out.push_str("MIME-Version: 1.0\r\n");
    out.push_str("Content-Type: text/plain; charset=utf-8\r\n\r\n");
    out.push_str(&msg.body);
    if !out.ends_with('\n') {
        out.push_str("\r\n");
    }
    out
}

pub fn import_eml(raw: &str) -> EmailRecord {
    let normalized = raw.replace("\r\n", "\n");
    let (header_part, body_part) = normalized.split_once("\n\n").unwrap_or((&normalized, ""));
    let mut rec = EmailRecord {
        from: String::new(),
        to: String::new(),
        subject: String::new(),
        date: String::new(),
        message_id: String::new(),
        body: body_part.trim_end().to_string(),
        attachments: Vec::new(),
    };
    for line in header_part.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let val = v.trim().to_string();
            match k.trim().to_ascii_lowercase().as_str() {
                "from" => rec.from = val,
                "to" => rec.to = val,
                "subject" => rec.subject = val,
                "date" => rec.date = val,
                "message-id" => rec.message_id = val,
                _ => {}
            }
        }
    }
    for line in body_part.lines() {
        if let Some(rest) = line.strip_prefix("Content-Disposition:") {
            if let Some(idx) = rest.find("filename=") {
                let fname = rest[idx + 9..]
                    .trim()
                    .trim_matches('"')
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !fname.is_empty() {
                    rec.attachments.push(fname.to_string());
                }
            }
        }
    }
    rec
}

pub fn export_mbox(messages: &[EmailRecord]) -> String {
    let mut out = String::new();
    for m in messages {
        out.push_str(&format!(
            "From {} {}\n",
            if m.from.is_empty() {
                "local@vellum"
            } else {
                &m.from
            },
            if m.date.is_empty() {
                "Thu Jan 01 00:00:00 2026"
            } else {
                &m.date
            }
        ));
        let eml = export_eml(m).replace("\r\n", "\n");
        for line in eml.lines() {
            if line.starts_with("From ") {
                out.push('>');
            }
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

pub fn import_mbox(mbox: &str) -> Vec<EmailRecord> {
    let normalized = mbox.replace("\r\n", "\n");
    let mut messages = Vec::new();
    let mut current = String::new();
    for line in normalized.lines() {
        if line.starts_with("From ") && !current.is_empty() {
            messages.push(import_eml(&current));
            current.clear();
            continue;
        }
        if line.starts_with("From ") && current.is_empty() {
            continue;
        }
        if let Some(unescaped) = line.strip_prefix(">From ") {
            current.push_str("From ");
            current.push_str(unescaped);
        } else {
            current.push_str(line);
        }
        current.push('\n');
    }
    if !current.trim().is_empty() {
        messages.push(import_eml(&current));
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docx_package_roundtrip_with_runs_tables_and_metadata() {
        let mut p = PlainParagraph::body("");
        p.runs = vec![
            RichRun {
                text: "Bold ".into(),
                bold: true,
                italic: false,
                underline: false,
                color: Some(ColorRgba::rgb(220, 38, 38)),
                font_size_pt: Some(14.0),
                hyperlink: None,
            },
            RichRun::plain("World & <friends>"),
        ];
        let pkg = RichDocPackage {
            title: Some("Annual Report".into()),
            author: Some("Vellum Tester".into()),
            paragraphs: vec![PlainParagraph::heading(1, "Summary"), p],
            tables: vec![vec![
                vec!["Key".into(), "Val".into()],
                vec!["RAM".into(), "22MB".into()],
            ]],
            header_text: Some("Confidential Local".into()),
            footer_text: Some("Offline Copy".into()),
            warnings: vec![],
        };
        let bytes = export_docx_package(&pkg).unwrap();
        let back = import_docx_package(&bytes).unwrap();
        assert_eq!(back.title.as_deref(), Some("Annual Report"));
        assert_eq!(back.author.as_deref(), Some("Vellum Tester"));
        assert_eq!(back.header_text.as_deref(), Some("Confidential Local"));
        assert_eq!(back.footer_text.as_deref(), Some("Offline Copy"));
        assert_eq!(back.paragraphs.len(), 2);
        assert_eq!(back.paragraphs[0].heading_level, Some(1));
        assert_eq!(back.paragraphs[1].runs.len(), 2);
        assert!(back.paragraphs[1].runs[0].bold);
        assert_eq!(back.paragraphs[1].runs[1].text, "World & <friends>");
        assert_eq!(back.tables.len(), 1);
        assert_eq!(back.tables[0][1][1], "22MB");
    }

    #[test]
    fn odt_ods_odp_roundtrips() {
        let odt = export_odt(&[
            PlainParagraph::heading(2, "Intro"),
            PlainParagraph::body("Hello & welcome"),
        ])
        .unwrap();
        let odt_back = import_odt(&odt).unwrap();
        assert_eq!(odt_back[0].heading_level, Some(2));
        assert_eq!(odt_back[1].text, "Hello & welcome");

        let ods = export_ods(&[SheetData {
            name: "Data".into(),
            rows: vec![
                vec!["Item".into(), "Qty".into()],
                vec!["Pen".into(), "42".into()],
            ],
        }])
        .unwrap();
        let ods_back = import_ods(&ods).unwrap();
        assert_eq!(ods_back[0].name, "Data");
        assert_eq!(ods_back[0].rows[1][1], "42");

        let odp = export_odp(&[SlideTextData {
            title: "Pitch".into(),
            bullets: vec!["Zero cloud".into(), "Pure Rust".into()],
            notes: "Speak clearly".into(),
        }])
        .unwrap();
        let odp_back = import_odp(&odp).unwrap();
        assert_eq!(odp_back[0].title, "Pitch");
        assert_eq!(odp_back[0].notes, "Speak clearly");
    }

    #[test]
    fn xlsx_and_pptx_with_notes_roundtrip() {
        let xlsx = export_xlsx(&[SheetData {
            name: "Budget".into(),
            rows: vec![
                vec!["Item".into(), "Cost".into(), "Ok".into()],
                vec!["Host".into(), "0".into(), "TRUE".into()],
                vec!["Sum".into(), "=SUM(B2:B2)".into(), "FALSE".into()],
            ],
        }])
        .unwrap();
        let xback = import_xlsx(&xlsx).unwrap();
        assert_eq!(xback[0].rows[1][2], "TRUE");
        assert_eq!(xback[0].rows[2][1], "=SUM(B2:B2)");

        let pptx = export_pptx(&[SlideTextData {
            title: "Deck".into(),
            bullets: vec!["One".into(), "Two".into()],
            notes: "Remember metrics".into(),
        }])
        .unwrap();
        let pback = import_pptx(&pptx).unwrap();
        assert_eq!(pback[0].title, "Deck");
        assert_eq!(pback[0].notes, "Remember metrics");
    }

    #[test]
    fn svg_eml_mbox_and_rtf_roundtrips() {
        let svg = svg_document(
            200.0,
            100.0,
            "<rect x=\"10\" y=\"20\" width=\"80\" height=\"40\" fill=\"#FFFFFF\"/><line x1=\"0\" y1=\"0\" x2=\"10\" y2=\"20\"/><text x=\"20\" y=\"45\">Node</text>",
        );
        let els = parse_svg_elements(&svg);
        assert_eq!(els.len(), 3);

        let msgs = vec![
            EmailRecord {
                from: "a@local".into(),
                to: "b@local".into(),
                subject: "Hello".into(),
                date: "2026-12-30".into(),
                message_id: "<1@local>".into(),
                body: "First line\nFrom inside body".into(),
                attachments: vec![],
            },
            EmailRecord {
                from: "c@local".into(),
                to: "b@local".into(),
                subject: "Second".into(),
                date: "2026-12-31".into(),
                message_id: "<2@local>".into(),
                body: "Bye".into(),
                attachments: vec![],
            },
        ];
        let mbox = export_mbox(&msgs);
        let parsed = import_mbox(&mbox);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].subject, "Hello");
        assert!(parsed[0].body.contains("From inside body"));
        assert_eq!(parsed[1].subject, "Second");

        let rtf = export_rtf(&[PlainParagraph::body("Hello RTF")]);
        let rback = import_rtf(&rtf);
        assert!(rback[0].text.contains("Hello RTF"));
    }

    #[test]
    fn security_audit_flags_macros_and_blocks_traversal() {
        let pkg = write_zip_entries(&[
            ("word/document.xml", b"<w:document/>"),
            ("word/vbaProject.bin", b"FAKE_MACRO"),
        ])
        .unwrap();
        let audit = audit_office_package(&pkg).unwrap();
        assert!(audit.has_macros);
        assert!(!audit.warnings.is_empty());
        assert!(write_zip_entries(&[("../evil.txt", b"boom")]).is_err());
    }
}
