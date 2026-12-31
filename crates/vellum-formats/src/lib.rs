//! Safe import/export codecs for Office Open XML (DOCX, XLSX, PPTX),
//! OpenDocument (ODT, ODS, ODP), RTF, TXT, CSV, SVG, EML, and MBOX.
//!
//! Built on zero-copy `quick-xml 0.43` `&str` events and bounded `zip` reading.
//! Every untrusted archive is validated against path traversal, entry count
//! limits, single-entry byte limits, compression-ratio zip bombs, XML event
//! floods, DOCTYPE declarations, and total uncompressed size limits.
//! Macros and embedded executables are NEVER executed or extracted.

mod mime_pim;
mod ooxml_rich;

pub use mime_pim::*;
pub use ooxml_rich::*;

use quick_xml::Reader;
use quick_xml::escape::unescape;
use quick_xml::events::{BytesCData, BytesRef, BytesText, Event};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use vellum_core::{
    ColorRgba, MAX_ARCHIVE_ENTRIES, MAX_ARCHIVE_ENTRY_BYTES, MAX_ARCHIVE_TOTAL_BYTES, Result,
    VellumError, csv_escape, csv_parse, validate_archive_member_path,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

// Safety limits for untrusted archives, XML, and spreadsheet grids.
const MAX_XML_EVENTS: usize = 500_000;
pub(crate) const MAX_ZIP_COMPRESSION_RATIO: u64 = 200;
pub(crate) const ZIP_RATIO_CHECK_THRESHOLD: u64 = 1024 * 1024;
const MAX_XLSX_ROWS: usize = 100_000;
const MAX_XLSX_COLS: usize = 1_024;
const MAX_XLSX_DENSE_CELLS: usize = 250_000;
const MAX_ODS_REPEAT_NONEMPTY: usize = 10_000;
const MAX_ODF_SPACE_REPEAT: usize = 1_024;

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

/// Reads an already-opened ZIP entry into UTF-8 text with size and ratio bounds.
fn read_zip_entry_text_bounded<R: Read>(
    entry: &mut zip::read::ZipFile<'_, R>,
    name: &str,
    total_read: &mut u64,
) -> Result<String> {
    let declared_size = entry.size();
    let compressed_size = entry.compressed_size();
    if declared_size > MAX_ARCHIVE_ENTRY_BYTES {
        return Err(VellumError::Security(format!(
            "Archive entry '{name}' exceeds max allowed size ({declared_size} bytes)"
        )));
    }
    let cap = (declared_size as usize).min(1024 * 1024);
    let mut buf = Vec::with_capacity(cap);
    let mut limited = entry.by_ref().take(MAX_ARCHIVE_ENTRY_BYTES + 1);
    limited.read_to_end(&mut buf)?;
    let inflated = buf.len() as u64;
    if inflated > MAX_ARCHIVE_ENTRY_BYTES {
        return Err(VellumError::Security(format!(
            "Archive entry '{name}' exceeded decompressed size limit"
        )));
    }
    if inflated > ZIP_RATIO_CHECK_THRESHOLD
        && inflated / compressed_size.max(1) > MAX_ZIP_COMPRESSION_RATIO
    {
        return Err(VellumError::Security(format!(
            "Archive entry '{name}' exceeded safe compression ratio"
        )));
    }
    *total_read = total_read.saturating_add(inflated);
    if *total_read > MAX_ARCHIVE_TOTAL_BYTES {
        return Err(VellumError::Security(
            "Archive exceeded total uncompressed size limit".into(),
        ));
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Safely reads an entry from a ZIP archive into UTF-8 text with strict bounds.
pub(crate) fn safe_read_zip_text<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    total_read: &mut u64,
) -> Result<String> {
    validate_archive_member_path(name)?;
    let mut entry = archive
        .by_name(name)
        .map_err(|_| VellumError::NotFound(format!("Archive entry '{name}' not found")))?;
    read_zip_entry_text_bounded(&mut entry, name, total_read)
}

pub(crate) fn open_safe_zip(bytes: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>> {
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
/// Rejects path-traversal / unsafe archive member paths with `VellumError::Security`.
pub fn audit_office_package(bytes: &[u8]) -> Result<PackageAudit> {
    let mut archive = open_safe_zip(bytes)?;
    let mut audit = PackageAudit {
        entry_count: archive.len(),
        ..Default::default()
    };
    let mut total_read = 0u64;
    let mut macro_flagged = false;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| VellumError::Format(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| VellumError::Format(e.to_string()))?
            .into_owned();
        validate_archive_member_path(&name)?;

        audit.total_uncompressed_bytes =
            audit.total_uncompressed_bytes.saturating_add(entry.size());
        let lower = name.to_ascii_lowercase();
        if lower.contains("vbaproject")
            || lower.ends_with("vbadata.xml")
            || (lower.ends_with(".bin") && lower.contains("macro"))
        {
            audit.has_macros = true;
            if !macro_flagged {
                macro_flagged = true;
                audit
                    .warnings
                    .push("Macro payload detected and ignored (macros are never executed).".into());
            }
        }
        if lower.contains("embeddings/") {
            audit
                .warnings
                .push(format!("Embedded object detected and ignored: {name}"));
        }
        if lower.ends_with(".exe") || lower.ends_with(".dll") || lower.ends_with(".ps1") {
            audit
                .warnings
                .push(format!("Executable content detected and ignored: {name}"));
        }
        if lower == "[content_types].xml" {
            let ct_xml = read_zip_entry_text_bounded(&mut entry, &name, &mut total_read)?;
            let ct_lower = ct_xml.to_ascii_lowercase();
            if ct_lower.contains("macroenabled") || ct_lower.contains("vbaproject") {
                audit.has_macros = true;
                if !macro_flagged {
                    macro_flagged = true;
                    audit.warnings.push(
                        "Macro-enabled content type detected and ignored (macros are never executed)."
                            .into(),
                    );
                }
            }
        } else if lower.ends_with(".rels") {
            let rels_xml = read_zip_entry_text_bounded(&mut entry, &name, &mut total_read)?;
            if has_external_rel(&rels_xml)? {
                audit.warnings.push(format!(
                    "External relationship target detected in {name} and ignored."
                ));
            }
        }
    }
    if audit.total_uncompressed_bytes > MAX_ARCHIVE_TOTAL_BYTES {
        return Err(VellumError::Security(
            "Archive total declared size exceeds safety limit".into(),
        ));
    }
    Ok(audit)
}

pub(crate) fn write_zip_entries(entries: &[(&str, &[u8])]) -> Result<Vec<u8>> {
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

/// Writes an ODF archive with `mimetype` as the first entry stored uncompressed.
fn write_odf_zip(mimetype: &[u8], other_entries: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer
            .start_file("mimetype", stored)
            .map_err(|e| VellumError::Format(e.to_string()))?;
        writer.write_all(mimetype)?;

        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in other_entries {
            validate_archive_member_path(name)?;
            writer
                .start_file(*name, deflated)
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

pub(crate) fn xml_text_unescape(t: &BytesText<'_>) -> String {
    let raw = t.xml10_content();
    unescape(&raw)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| raw.into_owned())
}

pub(crate) fn xml_cdata_text(c: &BytesCData<'_>) -> String {
    c.xml10_content().into_owned()
}

pub(crate) fn decode_general_ref(gr: &BytesRef<'_>) -> String {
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

pub(crate) fn local_name(full: &str) -> &str {
    full.rsplit_once(':').map(|(_, l)| l).unwrap_or(full)
}

/// Reads the next XML event while enforcing event-count limits and rejecting DOCTYPE.
pub(crate) fn read_xml_event<'a>(
    reader: &mut Reader<&'a [u8]>,
    events: &mut usize,
    ctx: &str,
) -> Result<Event<'a>> {
    *events = events.saturating_add(1);
    if *events > MAX_XML_EVENTS {
        return Err(VellumError::Security(format!(
            "{ctx} XML exceeded maximum event count ({MAX_XML_EVENTS})"
        )));
    }
    let ev = reader
        .read_event()
        .map_err(|e| VellumError::Format(format!("{ctx} XML parse error: {e}")))?;
    if matches!(ev, Event::DocType(_)) {
        return Err(VellumError::Security(format!(
            "{ctx} XML contains forbidden DOCTYPE declaration"
        )));
    }
    Ok(ev)
}

fn has_external_rel(rels_xml: &str) -> Result<bool> {
    let mut reader = Reader::from_str(rels_xml);
    let mut events = 0usize;
    loop {
        match read_xml_event(&mut reader, &mut events, "RELS")? {
            Event::Start(e) | Event::Empty(e)
                if local_name(e.name().as_ref()) == "Relationship" =>
            {
                for a in e.attributes().flatten() {
                    if local_name(a.key.as_ref()).eq_ignore_ascii_case("targetmode")
                        && a.value.trim().eq_ignore_ascii_case("external")
                    {
                        return Ok(true);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(false)
}

pub(crate) struct OoxmlRel {
    pub(crate) id: String,
    pub(crate) rel_type: String,
    pub(crate) target: String,
    pub(crate) external: bool,
}

pub(crate) fn parse_ooxml_rels(rels_xml: &str) -> Result<Vec<OoxmlRel>> {
    let mut reader = Reader::from_str(rels_xml);
    let mut events = 0usize;
    let mut rels = Vec::new();
    loop {
        match read_xml_event(&mut reader, &mut events, "RELS")? {
            Event::Start(e) | Event::Empty(e)
                if local_name(e.name().as_ref()) == "Relationship" =>
            {
                let mut rel = OoxmlRel {
                    id: String::new(),
                    rel_type: String::new(),
                    target: String::new(),
                    external: false,
                };
                for a in e.attributes().flatten() {
                    match local_name(a.key.as_ref()) {
                        "Id" => rel.id = a.value.into_owned(),
                        "Type" => rel.rel_type = a.value.into_owned(),
                        "Target" => rel.target = a.value.into_owned(),
                        "TargetMode" => {
                            rel.external = a.value.trim().eq_ignore_ascii_case("external");
                        }
                        _ => {}
                    }
                }
                if !rel.target.is_empty() {
                    rels.push(rel);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(rels)
}

/// Resolves an OOXML relationship target relative to `base_dir` (e.g. `"word"` or `"ppt/slides"`).
/// Returns `None` for external URLs or paths that escape the archive root.
pub(crate) fn resolve_ooxml_target(base_dir: &str, target: &str) -> Option<String> {
    let normalized = target.replace('\\', "/");
    if normalized.contains("://") || normalized.contains('\0') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    let source = if let Some(stripped) = normalized.strip_prefix('/') {
        stripped
    } else {
        for seg in base_dir.split('/') {
            if !seg.is_empty() {
                parts.push(seg);
            }
        }
        &normalized
    };
    for seg in source.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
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
                body.push_str("<w:tc>");
                for line in cell.split('\n') {
                    body.push_str(&format!(
                        "<w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
                        xml_escape(line)
                    ));
                }
                body.push_str("</w:tc>");
            }
            body.push_str("</w:tr>");
        }
        body.push_str("</w:tbl>");
    }

    let mut sect_refs = String::new();
    let mut doc_rels = String::from(
        r#"  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    let mut ct_overrides = String::from(
        r#"  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>"#,
    );
    let mut extra_files: Vec<(String, Vec<u8>)> = Vec::new();
    if let Some(hdr) = &pkg.header_text {
        let hxml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:hdr>"#,
            xml_escape(hdr)
        );
        extra_files.push(("word/header1.xml".into(), hxml.into_bytes()));
        doc_rels.push_str(
            "\n  <Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header1.xml\"/>",
        );
        ct_overrides.push_str(
            "\n  <Override PartName=\"/word/header1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/>",
        );
        sect_refs.push_str("<w:headerReference w:type=\"default\" r:id=\"rId3\"/>");
    }
    if let Some(ftr) = &pkg.footer_text {
        let fxml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:ftr>"#,
            xml_escape(ftr)
        );
        extra_files.push(("word/footer1.xml".into(), fxml.into_bytes()));
        doc_rels.push_str(
            "\n  <Relationship Id=\"rId4\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer\" Target=\"footer1.xml\"/>",
        );
        ct_overrides.push_str(
            "\n  <Override PartName=\"/word/footer1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml\"/>",
        );
        sect_refs.push_str("<w:footerReference w:type=\"default\" r:id=\"rId4\"/>");
    }

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>{body}<w:sectPr>{sect_refs}</w:sectPr></w:body>
</w:document>"#
    );
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:rPr><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:outlineLvl w:val="0"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="36"/><w:szCs w:val="36"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading2">
    <w:name w:val="heading 2"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:outlineLvl w:val="1"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading3">
    <w:name w:val="heading 3"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:outlineLvl w:val="2"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="24"/><w:szCs w:val="24"/></w:rPr>
  </w:style>
</w:styles>"#;
    let numbering_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="bullet"/>
      <w:lvlText w:val="•"/>
      <w:lvlJc w:val="left"/>
    </w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="decimal"/>
      <w:lvlText w:val="%1."/>
      <w:lvlJc w:val="left"/>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>
</w:numbering>"#;
    let document_rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n{doc_rels}\n</Relationships>"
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
    let content_types = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
{ct_overrides}
</Types>"#
    );
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
</Relationships>"#;

    let mut owned: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".into(), content_types.into_bytes()),
        ("_rels/.rels".into(), rels.as_bytes().to_vec()),
        ("word/document.xml".into(), document_xml.into_bytes()),
        ("word/styles.xml".into(), styles_xml.as_bytes().to_vec()),
        (
            "word/numbering.xml".into(),
            numbering_xml.as_bytes().to_vec(),
        ),
        (
            "word/_rels/document.xml.rels".into(),
            document_rels_xml.into_bytes(),
        ),
        ("docProps/core.xml".into(), core_xml.into_bytes()),
    ];
    owned.extend(extra_files);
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

    // Flag parts that we do not fully model yet (comments, footnotes, images, unknown parts).
    let mut saw_comments = false;
    let mut saw_notes = false;
    let mut saw_media = false;
    for i in 0..archive.len() {
        let name = archive
            .by_index(i)
            .map_err(|e| VellumError::Format(e.to_string()))?
            .name()
            .map_err(|e| VellumError::Format(e.to_string()))?
            .to_ascii_lowercase();
        if name.starts_with("word/comments") {
            saw_comments = true;
        } else if name.starts_with("word/footnotes") || name.starts_with("word/endnotes") {
            saw_notes = true;
        } else if name.starts_with("word/media/") {
            saw_media = true;
        } else if name.starts_with("word/")
            && !name.ends_with('/')
            && !name.starts_with("word/_rels/")
            && !name.starts_with("word/header")
            && !name.starts_with("word/footer")
            && !name.starts_with("word/theme/")
            && !matches!(
                name.as_str(),
                "word/document.xml"
                    | "word/styles.xml"
                    | "word/numbering.xml"
                    | "word/settings.xml"
                    | "word/websettings.xml"
                    | "word/fonttable.xml"
            )
        {
            pkg.warnings
                .push(format!("Unmodeled DOCX part preserved as warning: {name}"));
        }
    }
    if saw_comments {
        pkg.warnings
            .push("DOCX comments are present but not yet imported.".into());
    }
    if saw_notes {
        pkg.warnings
            .push("DOCX footnotes/endnotes are present but not yet imported.".into());
    }
    if saw_media {
        pkg.warnings
            .push("DOCX embedded images/media are present but not yet imported.".into());
    }

    if let Ok(core_xml) = safe_read_zip_text(&mut archive, "docProps/core.xml", &mut total) {
        let mut r = Reader::from_str(&core_xml);
        let mut events = 0usize;
        let mut cur_tag = String::new();
        loop {
            match read_xml_event(&mut r, &mut events, "DOCX core")? {
                Event::Start(e) => cur_tag = local_name(e.name().as_ref()).to_string(),
                Event::Text(t) => {
                    let s = xml_text_unescape(&t);
                    match cur_tag.as_str() {
                        "title" if !s.trim().is_empty() => pkg.title = Some(s),
                        "creator" if !s.trim().is_empty() => pkg.author = Some(s),
                        _ => {}
                    }
                }
                Event::CData(c) => {
                    let s = xml_cdata_text(&c);
                    match cur_tag.as_str() {
                        "title" if !s.trim().is_empty() => pkg.title = Some(s),
                        "creator" if !s.trim().is_empty() => pkg.author = Some(s),
                        _ => {}
                    }
                }
                Event::End(_) => cur_tag.clear(),
                Event::Eof => break,
                _ => {}
            }
        }
    }

    let mut header_paths = Vec::new();
    let mut footer_paths = Vec::new();
    if let Ok(rels_xml) =
        safe_read_zip_text(&mut archive, "word/_rels/document.xml.rels", &mut total)
    {
        for rel in parse_ooxml_rels(&rels_xml)? {
            if rel.external {
                continue;
            }
            if let Some(resolved) = resolve_ooxml_target("word", &rel.target) {
                if rel.rel_type.ends_with("/header") {
                    header_paths.push(resolved);
                } else if rel.rel_type.ends_with("/footer") {
                    footer_paths.push(resolved);
                }
            }
        }
    }
    if header_paths.is_empty() {
        header_paths.push("word/header1.xml".into());
    }
    if footer_paths.is_empty() {
        footer_paths.push("word/footer1.xml".into());
    }

    let mut header_parts = Vec::new();
    for path in header_paths {
        if let Ok(hxml) = safe_read_zip_text(&mut archive, &path, &mut total) {
            let txt = extract_xml_text_elements(&hxml, "t")?;
            if !txt.is_empty() {
                header_parts.push(txt.join(" "));
            }
        }
    }
    if !header_parts.is_empty() {
        pkg.header_text = Some(header_parts.join("\n"));
    }

    let mut footer_parts = Vec::new();
    for path in footer_paths {
        if let Ok(fxml) = safe_read_zip_text(&mut archive, &path, &mut total) {
            let txt = extract_xml_text_elements(&fxml, "t")?;
            if !txt.is_empty() {
                footer_parts.push(txt.join(" "));
            }
        }
    }
    if !footer_parts.is_empty() {
        pkg.footer_text = Some(footer_parts.join("\n"));
    }

    let xml = safe_read_zip_text(&mut archive, "word/document.xml", &mut total)?;
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(false);
    let mut events = 0usize;

    let mut cur_p: Option<PlainParagraph> = None;
    let mut cur_run: Option<RichRun> = None;
    let mut in_text = false;
    let mut tbl_depth = 0usize;
    let mut cur_tbl: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();
    let mut cell_para_count = 0usize;
    let mut in_tc = false;

    let push_str_target = |s: &str,
                           in_tc: bool,
                           cur_cell: &mut String,
                           cur_run: &mut Option<RichRun>,
                           cur_p: &mut Option<PlainParagraph>| {
        if in_tc {
            cur_cell.push_str(s);
        } else if let Some(r) = cur_run {
            r.text.push_str(s);
        } else if let Some(p) = cur_p {
            p.text.push_str(s);
        }
    };

    loop {
        match read_xml_event(&mut reader, &mut events, "DOCX")? {
            Event::Start(e) => {
                let qn = e.name();
                let lname = local_name(qn.as_ref());
                match lname {
                    "tbl" => {
                        tbl_depth += 1;
                        if tbl_depth == 1 {
                            cur_tbl.clear();
                        }
                    }
                    "tr" if tbl_depth == 1 => cur_row.clear(),
                    "tc" if tbl_depth == 1 => {
                        in_tc = true;
                        cur_cell.clear();
                        cell_para_count = 0;
                    }
                    "p" if tbl_depth == 0 => cur_p = Some(PlainParagraph::body("")),
                    "p" if in_tc => {
                        if cell_para_count > 0 {
                            cur_cell.push('\n');
                        }
                        cell_para_count += 1;
                    }
                    "r" if tbl_depth == 0 => cur_run = Some(RichRun::plain("")),
                    "t" => in_text = true,
                    "numPr" => {
                        if let Some(p) = &mut cur_p {
                            p.is_list_item = true;
                        }
                    }
                    _ => apply_docx_prop(lname, e.attributes().flatten(), &mut cur_p, &mut cur_run),
                }
            }
            Event::Empty(e) => {
                let qn = e.name();
                let lname = local_name(qn.as_ref());
                match lname {
                    "br" | "cr" => {
                        push_str_target("\n", in_tc, &mut cur_cell, &mut cur_run, &mut cur_p);
                    }
                    "tab" => {
                        push_str_target("\t", in_tc, &mut cur_cell, &mut cur_run, &mut cur_p);
                    }
                    _ => apply_docx_prop(lname, e.attributes().flatten(), &mut cur_p, &mut cur_run),
                }
            }
            Event::Text(t) if in_text => {
                let s = xml_text_unescape(&t);
                push_str_target(&s, in_tc, &mut cur_cell, &mut cur_run, &mut cur_p);
            }
            Event::CData(c) if in_text => {
                let s = xml_cdata_text(&c);
                push_str_target(&s, in_tc, &mut cur_cell, &mut cur_run, &mut cur_p);
            }
            Event::GeneralRef(gr) if in_text => {
                let s = decode_general_ref(&gr);
                push_str_target(&s, in_tc, &mut cur_cell, &mut cur_run, &mut cur_p);
            }
            Event::End(e) => {
                let qn = e.name();
                let lname = local_name(qn.as_ref());
                match lname {
                    "t" => in_text = false,
                    "r" if tbl_depth == 0 => {
                        if let (Some(r), Some(p)) = (cur_run.take(), &mut cur_p) {
                            p.text.push_str(&r.text);
                            if !r.text.is_empty() {
                                p.runs.push(r);
                            }
                        }
                    }
                    "p" if tbl_depth == 0 => {
                        if let Some(p) = cur_p.take() {
                            pkg.paragraphs.push(p);
                        }
                    }
                    "tc" if tbl_depth == 1 => {
                        in_tc = false;
                        cur_row.push(std::mem::take(&mut cur_cell));
                    }
                    "tr" if tbl_depth == 1 => cur_tbl.push(std::mem::take(&mut cur_row)),
                    "tbl" => {
                        if tbl_depth == 1 {
                            pkg.tables.push(std::mem::take(&mut cur_tbl));
                        }
                        tbl_depth = tbl_depth.saturating_sub(1);
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(pkg)
}

fn docx_toggle_val<'a>(
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
) -> bool {
    for attr in attrs {
        if local_name(attr.key.as_ref()) == "val" {
            let v = attr.value.trim();
            return !(v == "0"
                || v.eq_ignore_ascii_case("false")
                || v.eq_ignore_ascii_case("none"));
        }
    }
    true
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
                    if local_name(attr.key.as_ref()) == "val"
                        && let Some(num) = attr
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
                r.bold = docx_toggle_val(attrs);
            }
        }
        "i" => {
            if let Some(r) = cur_run {
                r.italic = docx_toggle_val(attrs);
            }
        }
        "u" => {
            if let Some(r) = cur_run {
                r.underline = docx_toggle_val(attrs);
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
                    if local_name(attr.key.as_ref()) == "val"
                        && let Ok(hp) = attr.value.parse::<f32>()
                    {
                        r.font_size_pt = Some(hp / 2.0);
                    }
                }
            }
        }
        _ => {}
    }
}

fn extract_xml_text_elements(xml: &str, target_local: &str) -> Result<Vec<String>> {
    let mut r = Reader::from_str(xml);
    let mut events = 0usize;
    let mut out = Vec::new();
    let mut in_target = false;
    let mut cur = String::new();
    loop {
        match read_xml_event(&mut r, &mut events, "XML")? {
            Event::Start(e) if local_name(e.name().as_ref()) == target_local => {
                in_target = true;
                cur.clear();
            }
            Event::Text(t) if in_target => cur.push_str(&xml_text_unescape(&t)),
            Event::CData(c) if in_target => cur.push_str(&xml_cdata_text(&c)),
            Event::GeneralRef(gr) if in_target => cur.push_str(&decode_general_ref(&gr)),
            Event::End(e) if local_name(e.name().as_ref()) == target_local => {
                in_target = false;
                let s = cur.trim().to_string();
                if !s.is_empty() {
                    out.push(s);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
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

    write_odf_zip(
        b"application/vnd.oasis.opendocument.text",
        &[
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("content.xml", content_xml.as_bytes()),
        ],
    )
}

fn odf_space_count<'a>(
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
) -> usize {
    for a in attrs {
        if local_name(a.key.as_ref()) == "c"
            && let Ok(n) = a.value.trim().parse::<usize>()
        {
            return n.min(MAX_ODF_SPACE_REPEAT);
        }
    }
    1
}

pub fn import_odt(bytes: &[u8]) -> Result<Vec<PlainParagraph>> {
    let _audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;
    let xml = safe_read_zip_text(&mut archive, "content.xml", &mut total)?;
    let mut reader = Reader::from_str(&xml);
    let mut events = 0usize;
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_heading: Option<u8> = None;
    let mut in_block = false;

    loop {
        match read_xml_event(&mut reader, &mut events, "ODT")? {
            Event::Start(e) => {
                let qn = e.name();
                let n = local_name(qn.as_ref());
                if n == "p" {
                    in_block = true;
                    cur.clear();
                    cur_heading = None;
                } else if n == "h" {
                    in_block = true;
                    cur.clear();
                    cur_heading = Some(1);
                    for a in e.attributes().flatten() {
                        if local_name(a.key.as_ref()) == "outline-level"
                            && let Ok(lvl) = a.value.parse::<u8>()
                        {
                            cur_heading = Some(lvl);
                        }
                    }
                }
            }
            Event::Empty(e) if in_block => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "s" => {
                        let count = odf_space_count(e.attributes().flatten());
                        cur.extend(std::iter::repeat_n(' ', count));
                    }
                    "tab" => cur.push('\t'),
                    "line-break" => cur.push('\n'),
                    _ => {}
                }
            }
            Event::Text(t) if in_block => cur.push_str(&xml_text_unescape(&t)),
            Event::CData(c) if in_block => cur.push_str(&xml_cdata_text(&c)),
            Event::GeneralRef(gr) if in_block => cur.push_str(&decode_general_ref(&gr)),
            Event::End(e) => {
                let qn = e.name();
                let n = local_name(qn.as_ref());
                if (n == "p" || n == "h") && in_block {
                    in_block = false;
                    let mut p = PlainParagraph::body(std::mem::take(&mut cur));
                    p.heading_level = cur_heading;
                    p.bold = cur_heading.is_some();
                    out.push(p);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

// ============================================================================
// RTF / TXT
// ============================================================================

fn cp1252_to_char(b: u8) -> char {
    match b {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        other => other as char,
    }
}

fn is_rtf_skip_destination(cmd: &str) -> bool {
    matches!(
        cmd,
        "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "header" | "footer" | "listtable"
    )
}

pub fn export_rtf(paragraphs: &[PlainParagraph]) -> String {
    let mut out = String::from("{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0 Helvetica;}}\n");
    let mut utf16_buf = [0u16; 2];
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
                '\t' => out.push_str("\\tab "),
                c if c.is_ascii() => out.push(c),
                c => {
                    for unit in c.encode_utf16(&mut utf16_buf) {
                        let signed = *unit as i16;
                        out.push_str(&format!("\\u{signed}?"));
                    }
                }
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
    let mut depth = 0usize;
    let mut skip_depth: Option<usize> = None;
    let mut just_opened_group = false;
    let mut pending_high_surrogate: Option<u16> = None;

    let flush_surrogate = |pending: &mut Option<u16>, cur: &mut String| {
        if let Some(hi) = pending.take()
            && let Some(ch) = char::from_u32(hi as u32)
        {
            cur.push(ch);
        }
    };

    while let Some(c) = chars.next() {
        match c {
            '{' => {
                depth += 1;
                just_opened_group = true;
            }
            '}' => {
                if let Some(sd) = skip_depth
                    && depth <= sd
                {
                    skip_depth = None;
                }
                depth = depth.saturating_sub(1);
                just_opened_group = false;
            }
            '\\' => {
                let opened = just_opened_group;
                just_opened_group = false;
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
                        if skip_depth.is_some() {
                            continue;
                        }
                        flush_surrogate(&mut pending_high_surrogate, &mut cur);
                        match esc {
                            '\\' | '{' | '}' => cur.push(esc),
                            '\'' => {
                                let h1 = chars.next();
                                let h2 = chars.next();
                                if let (Some(a), Some(b)) = (h1, h2) {
                                    let mut hex = String::with_capacity(2);
                                    hex.push(a);
                                    hex.push(b);
                                    if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                                        cur.push(cp1252_to_char(byte));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                } else {
                    let mut num_str = String::new();
                    while let Some(&nc) = chars.peek() {
                        if nc.is_ascii_digit() || (num_str.is_empty() && nc == '-') {
                            num_str.push(nc);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if chars.peek() == Some(&' ') {
                        chars.next();
                    }
                    if opened && skip_depth.is_none() && is_rtf_skip_destination(&cmd) {
                        skip_depth = Some(depth);
                        continue;
                    }
                    if skip_depth.is_some() {
                        continue;
                    }
                    match cmd.as_str() {
                        "par" => {
                            flush_surrogate(&mut pending_high_surrogate, &mut cur);
                            let text = cur.trim().to_string();
                            if !text.is_empty() {
                                out.push(PlainParagraph::body(text));
                            }
                            cur.clear();
                        }
                        "line" => {
                            flush_surrogate(&mut pending_high_surrogate, &mut cur);
                            cur.push('\n');
                        }
                        "tab" => {
                            flush_surrogate(&mut pending_high_surrogate, &mut cur);
                            cur.push('\t');
                        }
                        "u" => {
                            // Consume the fallback substitution character if present (e.g. '?').
                            if let Some(&fc) = chars.peek()
                                && fc != '\\'
                                && fc != '{'
                                && fc != '}'
                            {
                                chars.next();
                            }
                            if let Ok(n) = num_str.parse::<i32>() {
                                let code = if n < 0 { (n as i16) as u16 } else { n as u16 };
                                if (0xD800..=0xDBFF).contains(&code) {
                                    flush_surrogate(&mut pending_high_surrogate, &mut cur);
                                    pending_high_surrogate = Some(code);
                                } else if (0xDC00..=0xDFFF).contains(&code)
                                    && let Some(hi) = pending_high_surrogate.take()
                                {
                                    let combined = 0x10000
                                        + (((hi - 0xD800) as u32) << 10)
                                        + ((code - 0xDC00) as u32);
                                    if let Some(ch) = char::from_u32(combined) {
                                        cur.push(ch);
                                    }
                                } else {
                                    flush_surrogate(&mut pending_high_surrogate, &mut cur);
                                    if let Some(ch) = char::from_u32(code as u32) {
                                        cur.push(ch);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            '\r' | '\n' => {
                just_opened_group = false;
            }
            _ => {
                just_opened_group = false;
                if skip_depth.is_none() {
                    flush_surrogate(&mut pending_high_surrogate, &mut cur);
                    cur.push(c);
                }
            }
        }
    }
    flush_surrogate(&mut pending_high_surrogate, &mut cur);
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

pub(crate) fn col_to_a1(col: usize) -> String {
    let mut n = col + 1;
    let mut s = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        s.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    s
}

/// Sanitizes an Excel worksheet name: replaces forbidden chars, enforces 31-char max,
/// and deduplicates case-insensitively.
pub(crate) fn sanitize_xlsx_sheet_name(raw: &str, used_lower: &mut Vec<String>) -> String {
    let mut base: String = raw
        .chars()
        .map(|c| match c {
            '\\' | '/' | '?' | '*' | '[' | ']' | ':' => '_',
            other => other,
        })
        .collect();
    base = base.trim().to_string();
    if base.is_empty() {
        base = "Sheet".to_string();
    }
    let truncated: String = base.chars().take(31).collect();
    let mut candidate = truncated.clone();
    let mut suffix = 2usize;
    while used_lower.contains(&candidate.to_ascii_lowercase()) {
        let tag = format!("_{suffix}");
        let max_prefix = 31usize.saturating_sub(tag.len());
        let prefix: String = truncated.chars().take(max_prefix).collect();
        candidate = format!("{prefix}{tag}");
        suffix += 1;
    }
    used_lower.push(candidate.to_ascii_lowercase());
    candidate
}

pub fn export_xlsx(sheets: &[SheetData]) -> Result<Vec<u8>> {
    let mut owned_files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut sheet_xml_refs = String::new();
    let mut rels_xml = String::new();
    let mut ct_overrides = String::new();
    let mut used_names = Vec::new();
    let mut shared_strings: Vec<String> = Vec::new();
    let mut shared_index: BTreeMap<String, usize> = BTreeMap::new();

    let mut intern_string = |s: &str| -> usize {
        if let Some(&idx) = shared_index.get(s) {
            idx
        } else {
            let idx = shared_strings.len();
            shared_strings.push(s.to_string());
            shared_index.insert(s.to_string(), idx);
            idx
        }
    };

    for (i, sheet) in sheets.iter().enumerate() {
        let idx = i + 1;
        let safe_name = sanitize_xlsx_sheet_name(&sheet.name, &mut used_names);
        sheet_xml_refs.push_str(&format!(
            "<sheet name=\"{}\" sheetId=\"{idx}\" r:id=\"rId{idx}\"/>",
            xml_escape(&safe_name)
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
            let style_attr = if r == 0 { " s=\"1\"" } else { "" };
            rows_xml.push_str(&format!("<row r=\"{rn}\">"));
            for (c, val) in row.iter().enumerate() {
                if val.is_empty() {
                    continue;
                }
                let addr = format!("{}{rn}", col_to_a1(c));
                if let Some(formula) = val.strip_prefix('=') {
                    rows_xml.push_str(&format!(
                        "<c r=\"{addr}\"{style_attr}><f>{}</f></c>",
                        xml_escape(formula)
                    ));
                } else if matches!(val.trim().parse::<f64>(), Ok(n) if n.is_finite()) {
                    rows_xml.push_str(&format!(
                        "<c r=\"{addr}\"{style_attr}><v>{}</v></c>",
                        val.trim()
                    ));
                } else if val.eq_ignore_ascii_case("TRUE") || val.eq_ignore_ascii_case("FALSE") {
                    let b = if val.eq_ignore_ascii_case("TRUE") {
                        "1"
                    } else {
                        "0"
                    };
                    rows_xml.push_str(&format!(
                        "<c r=\"{addr}\" t=\"b\"{style_attr}><v>{b}</v></c>"
                    ));
                } else {
                    let si = intern_string(val);
                    rows_xml.push_str(&format!(
                        "<c r=\"{addr}\" t=\"s\"{style_attr}><v>{si}</v></c>"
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

    let styles_rid = sheets.len() + 1;
    let ss_rid = sheets.len() + 2;
    rels_xml.push_str(&format!(
        "<Relationship Id=\"rId{styles_rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>"
    ));
    rels_xml.push_str(&format!(
        "<Relationship Id=\"rId{ss_rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings\" Target=\"sharedStrings.xml\"/>"
    ));
    ct_overrides.push_str(
        "<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>",
    );
    ct_overrides.push_str(
        "<Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>",
    );

    let mut ss_items = String::new();
    for s in &shared_strings {
        ss_items.push_str(&format!(
            "<si><t xml:space=\"preserve\">{}</t></si>",
            xml_escape(s)
        ));
    }
    let ss_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{c}" uniqueCount="{c}">{ss_items}</sst>"#,
        c = shared_strings.len()
    );
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="2">
    <font><sz val="11"/><name val="Calibri"/></font>
    <font><b/><sz val="11"/><name val="Calibri"/></font>
  </fonts>
  <fills count="2">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="gray125"/></fill>
  </fills>
  <borders count="1">
    <border><left/><right/><top/><bottom/><diagonal/></border>
  </borders>
  <cellStyleXfs count="1">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
  </cellStyleXfs>
  <cellXfs count="2">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>
  </cellXfs>
</styleSheet>"#;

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
    owned_files.push(("xl/styles.xml".into(), styles_xml.as_bytes().to_vec()));
    owned_files.push(("xl/sharedStrings.xml".into(), ss_xml.into_bytes()));

    let refs: Vec<(&str, &[u8])> = owned_files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    write_zip_entries(&refs)
}

pub fn import_xlsx(bytes: &[u8]) -> Result<Vec<SheetData>> {
    let _audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;

    let shared_strings: Vec<String> =
        match safe_read_zip_text(&mut archive, "xl/sharedStrings.xml", &mut total) {
            Ok(xml) => {
                let mut r = Reader::from_str(&xml);
                let mut events = 0usize;
                let mut list = Vec::new();
                let mut cur = String::new();
                let mut in_t = false;
                let mut in_si = false;
                let mut rph_depth = 0usize;
                loop {
                    match read_xml_event(&mut r, &mut events, "XLSX sharedStrings")? {
                        Event::Start(e) => {
                            let qn = e.name();
                            match local_name(qn.as_ref()) {
                                "si" => {
                                    in_si = true;
                                    cur.clear();
                                    rph_depth = 0;
                                }
                                "rPh" if in_si => rph_depth += 1,
                                "t" if in_si && rph_depth == 0 => in_t = true,
                                _ => {}
                            }
                        }
                        Event::Text(t) if in_t && in_si && rph_depth == 0 => {
                            cur.push_str(&xml_text_unescape(&t));
                        }
                        Event::CData(c) if in_t && in_si && rph_depth == 0 => {
                            cur.push_str(&xml_cdata_text(&c));
                        }
                        Event::GeneralRef(gr) if in_t && in_si && rph_depth == 0 => {
                            cur.push_str(&decode_general_ref(&gr));
                        }
                        Event::End(e) => {
                            let qn = e.name();
                            match local_name(qn.as_ref()) {
                                "t" if rph_depth == 0 => in_t = false,
                                "rPh" => rph_depth = rph_depth.saturating_sub(1),
                                "si" => {
                                    in_si = false;
                                    in_t = false;
                                    rph_depth = 0;
                                    list.push(std::mem::take(&mut cur));
                                }
                                _ => {}
                            }
                        }
                        Event::Eof => break,
                        _ => {}
                    }
                }
                list
            }
            Err(VellumError::Security(e)) => return Err(VellumError::Security(e)),
            Err(_) => Vec::new(),
        };

    let mut rel_targets: BTreeMap<String, String> = BTreeMap::new();
    if let Ok(rels_xml) = safe_read_zip_text(&mut archive, "xl/_rels/workbook.xml.rels", &mut total)
    {
        for rel in parse_ooxml_rels(&rels_xml)? {
            if !rel.external
                && let Some(resolved) = resolve_ooxml_target("xl", &rel.target)
            {
                rel_targets.insert(rel.id, resolved);
            }
        }
    }

    let mut sheet_entries: Vec<(String, Option<String>)> = Vec::new();
    if let Ok(wb_xml) = safe_read_zip_text(&mut archive, "xl/workbook.xml", &mut total) {
        let mut r = Reader::from_str(&wb_xml);
        let mut events = 0usize;
        loop {
            match read_xml_event(&mut r, &mut events, "XLSX workbook")? {
                Event::Empty(e) | Event::Start(e) if local_name(e.name().as_ref()) == "sheet" => {
                    let mut name = String::new();
                    let mut rid: Option<String> = None;
                    for a in e.attributes().flatten() {
                        match local_name(a.key.as_ref()) {
                            "name" => name = a.value.into_owned(),
                            "id" => rid = Some(a.value.into_owned()),
                            _ => {}
                        }
                    }
                    sheet_entries.push((name, rid));
                }
                Event::Eof => break,
                _ => {}
            }
        }
    }

    if sheet_entries.is_empty() {
        sheet_entries.push(("Sheet1".into(), None));
    }

    let mut sheets = Vec::new();
    for (i, (raw_name, rid)) in sheet_entries.into_iter().enumerate() {
        let path = rid
            .as_deref()
            .and_then(|id| rel_targets.get(id).cloned())
            .unwrap_or_else(|| format!("xl/worksheets/sheet{}.xml", i + 1));
        let xml = match safe_read_zip_text(&mut archive, &path, &mut total) {
            Ok(x) => x,
            Err(VellumError::Security(e)) => return Err(VellumError::Security(e)),
            Err(_) => continue,
        };
        let mut r = Reader::from_str(&xml);
        let mut events = 0usize;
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
            match read_xml_event(&mut r, &mut events, "XLSX sheet")? {
                Event::Start(e) => {
                    let qn = e.name();
                    match local_name(qn.as_ref()) {
                        "c" => {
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
                        }
                        "v" => in_v = true,
                        "t" => in_t = true,
                        "f" => in_f = true,
                        _ => {}
                    }
                }
                Event::Text(t) if in_v || in_t || in_f => {
                    let s = xml_text_unescape(&t);
                    if in_f {
                        cur_formula.get_or_insert_with(|| "=".into()).push_str(&s);
                    } else {
                        cur_val.push_str(&s);
                    }
                }
                Event::CData(c) if in_v || in_t || in_f => {
                    let s = xml_cdata_text(&c);
                    if in_f {
                        cur_formula.get_or_insert_with(|| "=".into()).push_str(&s);
                    } else {
                        cur_val.push_str(&s);
                    }
                }
                Event::GeneralRef(gr) if in_v || in_t || in_f => {
                    let s = decode_general_ref(&gr);
                    if in_f {
                        cur_formula.get_or_insert_with(|| "=".into()).push_str(&s);
                    } else {
                        cur_val.push_str(&s);
                    }
                }
                Event::End(e) => {
                    let qn = e.name();
                    match local_name(qn.as_ref()) {
                        "v" => in_v = false,
                        "t" => in_t = false,
                        "f" => in_f = false,
                        "c" => {
                            if let Some((row, col)) = parse_a1(&cur_addr) {
                                if row >= MAX_XLSX_ROWS || col >= MAX_XLSX_COLS {
                                    return Err(VellumError::Security(format!(
                                        "XLSX cell coordinate '{cur_addr}' exceeds safe bounds"
                                    )));
                                }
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
                                    // Handles numeric, inlineStr, str, e, and d cells.
                                    cur_val.clone()
                                };
                                max_r = max_r.max(row);
                                max_c = max_c.max(col);
                                cells.insert((row, col), final_val);
                            }
                        }
                        _ => {}
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }

        let rows = if cells.is_empty() {
            Vec::new()
        } else {
            let num_rows = max_r + 1;
            let num_cols = max_c + 1;
            let total_cells = num_rows.checked_mul(num_cols).ok_or_else(|| {
                VellumError::Security("XLSX dense grid dimensions overflow".into())
            })?;
            if num_rows > MAX_XLSX_ROWS
                || num_cols > MAX_XLSX_COLS
                || total_cells > MAX_XLSX_DENSE_CELLS
            {
                return Err(VellumError::Security(format!(
                    "XLSX grid ({num_rows}x{num_cols}) exceeds safe allocation limit"
                )));
            }
            let mut grid = vec![vec![String::new(); num_cols]; num_rows];
            for ((rr, cc), v) in cells {
                grid[rr][cc] = v;
            }
            grid
        };
        let name = if raw_name.is_empty() {
            format!("Sheet{}", i + 1)
        } else {
            raw_name
        };
        sheets.push(SheetData { name, rows });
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
                } else if cell.starts_with('=') {
                    let of_formula = format!("of:{cell}");
                    tables.push_str(&format!(
                        "<table:table-cell table:formula=\"{}\"><text:p>{}</text:p></table:table-cell>",
                        xml_escape(&of_formula),
                        xml_escape(cell)
                    ));
                } else if let Ok(n) = cell.trim().parse::<f64>()
                    && n.is_finite()
                {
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
    write_odf_zip(
        b"application/vnd.oasis.opendocument.spreadsheet",
        &[
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("content.xml", content_xml.as_bytes()),
        ],
    )
}

fn parse_ods_formula(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("of:") {
        rest.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("OF:") {
        rest.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn import_ods(bytes: &[u8]) -> Result<Vec<SheetData>> {
    let _audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;
    let xml = safe_read_zip_text(&mut archive, "content.xml", &mut total)?;
    let mut r = Reader::from_str(&xml);
    let mut events = 0usize;
    let mut sheets = Vec::new();
    let mut cur_sheet: Option<SheetData> = None;
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();
    let mut cur_formula: Option<String> = None;
    let mut cur_col_repeat = 1usize;
    let mut cur_row_repeat = 1usize;
    let mut pending_empty_cols = 0usize;
    let mut pending_empty_rows = 0usize;
    let mut expanded_cells = 0usize;
    let mut in_p = false;

    let push_ods_cell = |val: String,
                         repeat: usize,
                         cur_row: &mut Vec<String>,
                         pending_empty_cols: &mut usize,
                         expanded_cells: &mut usize|
     -> Result<()> {
        if val.is_empty() {
            *pending_empty_cols = pending_empty_cols.saturating_add(repeat);
            return Ok(());
        }
        if repeat > MAX_ODS_REPEAT_NONEMPTY {
            return Err(VellumError::Security(format!(
                "ODS column repeat ({repeat}) exceeds safe limit"
            )));
        }
        let new_len = cur_row
            .len()
            .saturating_add(*pending_empty_cols)
            .saturating_add(repeat);
        if new_len > MAX_XLSX_COLS {
            return Err(VellumError::Security(format!(
                "ODS row width ({new_len}) exceeds safe limit"
            )));
        }
        let add_cells = (*pending_empty_cols).saturating_add(repeat);
        *expanded_cells = expanded_cells.saturating_add(add_cells);
        if *expanded_cells > MAX_XLSX_DENSE_CELLS {
            return Err(VellumError::Security(
                "ODS expanded cell count exceeds safe limit".into(),
            ));
        }
        for _ in 0..*pending_empty_cols {
            cur_row.push(String::new());
        }
        *pending_empty_cols = 0;
        for _ in 0..repeat {
            cur_row.push(val.clone());
        }
        Ok(())
    };

    loop {
        match read_xml_event(&mut r, &mut events, "ODS")? {
            Event::Start(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "table" => {
                        let mut name = format!("Sheet{}", sheets.len() + 1);
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "name" {
                                name = a.value.into_owned();
                            }
                        }
                        cur_sheet = Some(SheetData {
                            name,
                            rows: Vec::new(),
                        });
                        pending_empty_rows = 0;
                        expanded_cells = 0;
                    }
                    "table-row" => {
                        cur_row.clear();
                        pending_empty_cols = 0;
                        cur_row_repeat = 1;
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "number-rows-repeated"
                                && let Ok(n) = a.value.trim().parse::<usize>()
                            {
                                cur_row_repeat = n;
                            }
                        }
                    }
                    "table-cell" => {
                        cur_cell.clear();
                        cur_formula = None;
                        cur_col_repeat = 1;
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "number-columns-repeated" => {
                                    if let Ok(n) = a.value.trim().parse::<usize>() {
                                        cur_col_repeat = n;
                                    }
                                }
                                "formula" => {
                                    let f = parse_ods_formula(&a.value);
                                    if !f.is_empty() {
                                        cur_formula = Some(f);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    "p" => in_p = true,
                    _ => {}
                }
            }
            Event::Empty(e) => {
                let qn = e.name();
                if local_name(qn.as_ref()) == "table-cell" {
                    let mut repeat = 1usize;
                    let mut formula = String::new();
                    for a in e.attributes().flatten() {
                        match local_name(a.key.as_ref()) {
                            "number-columns-repeated" => {
                                if let Ok(n) = a.value.trim().parse::<usize>() {
                                    repeat = n;
                                }
                            }
                            "formula" => formula = parse_ods_formula(&a.value),
                            _ => {}
                        }
                    }
                    push_ods_cell(
                        formula,
                        repeat,
                        &mut cur_row,
                        &mut pending_empty_cols,
                        &mut expanded_cells,
                    )?;
                }
            }
            Event::Text(t) if in_p => cur_cell.push_str(&xml_text_unescape(&t)),
            Event::CData(c) if in_p => cur_cell.push_str(&xml_cdata_text(&c)),
            Event::GeneralRef(gr) if in_p => cur_cell.push_str(&decode_general_ref(&gr)),
            Event::End(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "p" => in_p = false,
                    "table-cell" => {
                        let val = cur_formula
                            .take()
                            .unwrap_or_else(|| std::mem::take(&mut cur_cell));
                        push_ods_cell(
                            val,
                            cur_col_repeat,
                            &mut cur_row,
                            &mut pending_empty_cols,
                            &mut expanded_cells,
                        )?;
                        cur_col_repeat = 1;
                    }
                    "table-row" => {
                        if let Some(s) = &mut cur_sheet {
                            if cur_row.is_empty() {
                                pending_empty_rows =
                                    pending_empty_rows.saturating_add(cur_row_repeat);
                            } else {
                                if cur_row_repeat > MAX_ODS_REPEAT_NONEMPTY {
                                    return Err(VellumError::Security(format!(
                                        "ODS row repeat ({cur_row_repeat}) exceeds safe limit"
                                    )));
                                }
                                let new_rows = s
                                    .rows
                                    .len()
                                    .saturating_add(pending_empty_rows)
                                    .saturating_add(cur_row_repeat);
                                if new_rows > MAX_XLSX_ROWS {
                                    return Err(VellumError::Security(format!(
                                        "ODS row count ({new_rows}) exceeds safe limit"
                                    )));
                                }
                                for _ in 0..pending_empty_rows {
                                    s.rows.push(Vec::new());
                                }
                                pending_empty_rows = 0;
                                let row = std::mem::take(&mut cur_row);
                                for _ in 0..cur_row_repeat {
                                    s.rows.push(row.clone());
                                }
                            }
                        }
                        pending_empty_cols = 0;
                        cur_row_repeat = 1;
                    }
                    "table" => {
                        pending_empty_rows = 0;
                        if let Some(s) = cur_sheet.take() {
                            sheets.push(s);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(sheets)
}

fn parse_a1(addr: &str) -> Option<(usize, usize)> {
    let mut col = 0usize;
    let mut row = 0usize;
    let mut saw_col = false;
    let mut saw_row = false;
    for b in addr.trim().bytes() {
        if b.is_ascii_alphabetic() {
            if saw_row {
                return None;
            }
            saw_col = true;
            let digit = (b.to_ascii_uppercase() - b'A') as usize + 1;
            col = col.checked_mul(26)?.checked_add(digit)?;
        } else if b.is_ascii_digit() {
            saw_row = true;
            let digit = (b - b'0') as usize;
            row = row.checked_mul(10)?.checked_add(digit)?;
        } else {
            return None;
        }
    }
    if !saw_col || !saw_row {
        return None;
    }
    Some((row.checked_sub(1)?, col.checked_sub(1)?))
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

pub(crate) fn extract_drawing_paragraphs(xml: &str) -> Result<Vec<String>> {
    let mut r = Reader::from_str(xml);
    let mut events = 0usize;
    let mut out = Vec::new();
    let mut in_p = false;
    let mut in_t = false;
    let mut cur = String::new();
    loop {
        match read_xml_event(&mut r, &mut events, "PPTX")? {
            Event::Start(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "p" => {
                        in_p = true;
                        cur.clear();
                    }
                    "t" if in_p => in_t = true,
                    _ => {}
                }
            }
            Event::Empty(e) if in_p && local_name(e.name().as_ref()) == "br" => {
                cur.push('\n');
            }
            Event::Text(t) if in_p && in_t => cur.push_str(&xml_text_unescape(&t)),
            Event::CData(c) if in_p && in_t => cur.push_str(&xml_cdata_text(&c)),
            Event::GeneralRef(gr) if in_p && in_t => cur.push_str(&decode_general_ref(&gr)),
            Event::End(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "t" => in_t = false,
                    "p" if in_p => {
                        in_p = false;
                        in_t = false;
                        let s = cur.trim().to_string();
                        if !s.is_empty() {
                            out.push(s);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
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
    <p:sp>
      <p:spPr><a:xfrm><a:off x="685800" y="457200"/><a:ext cx="10820400" cy="1143000"/></a:xfrm></p:spPr>
      <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:sp>
      <p:spPr><a:xfrm><a:off x="685800" y="1828800"/><a:ext cx="10820400" cy="4572000"/></a:xfrm></p:spPr>
      <p:txBody><a:bodyPr/><a:lstStyle/>{body_ps}</p:txBody>
    </p:sp>
  </p:spTree></p:cSld>
</p:sld>"#,
            xml_escape(&slide.title)
        );
        owned.push((format!("ppt/slides/slide{idx}.xml"), s_xml.into_bytes()));

        if !slide.notes.is_empty() {
            let n_xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:notes>"#,
                xml_escape(&slide.notes)
            );
            owned.push((
                format!("ppt/notesSlides/notesSlide{idx}.xml"),
                n_xml.into_bytes(),
            ));
            let s_rels = format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide{idx}.xml"/>
</Relationships>"#
            );
            owned.push((
                format!("ppt/slides/_rels/slide{idx}.xml.rels"),
                s_rels.into_bytes(),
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
  <p:sldSz cx="12192000" cy="6858000" type="screen16x9"/>
  <p:notesSz cx="6858000" cy="9144000"/>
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
    let _audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;

    let mut pres_rel_map: BTreeMap<String, String> = BTreeMap::new();
    if let Ok(rels_xml) =
        safe_read_zip_text(&mut archive, "ppt/_rels/presentation.xml.rels", &mut total)
    {
        for rel in parse_ooxml_rels(&rels_xml)? {
            if !rel.external
                && let Some(resolved) = resolve_ooxml_target("ppt", &rel.target)
            {
                pres_rel_map.insert(rel.id, resolved);
            }
        }
    }

    let mut slide_paths: Vec<String> = Vec::new();
    if let Ok(pres_xml) = safe_read_zip_text(&mut archive, "ppt/presentation.xml", &mut total) {
        let mut r = Reader::from_str(&pres_xml);
        let mut events = 0usize;
        loop {
            match read_xml_event(&mut r, &mut events, "PPTX presentation")? {
                Event::Start(e) | Event::Empty(e) if local_name(e.name().as_ref()) == "sldId" => {
                    for a in e.attributes().flatten() {
                        if local_name(a.key.as_ref()) == "id"
                            && let Some(path) = pres_rel_map.get(a.value.as_ref())
                        {
                            slide_paths.push(path.clone());
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
    }

    if slide_paths.is_empty() {
        for idx in 1..=512 {
            let p = format!("ppt/slides/slide{idx}.xml");
            if archive.by_name(&p).is_ok() {
                slide_paths.push(p);
            } else {
                break;
            }
        }
    }

    let mut slides = Vec::new();
    for (i, path) in slide_paths.into_iter().enumerate() {
        let idx = i + 1;
        let xml = match safe_read_zip_text(&mut archive, &path, &mut total) {
            Ok(x) => x,
            Err(VellumError::Security(e)) => return Err(VellumError::Security(e)),
            Err(_) => continue,
        };
        let mut texts = extract_drawing_paragraphs(&xml)?;
        let title = if texts.is_empty() {
            format!("Slide {idx}")
        } else {
            texts.remove(0)
        };

        let (slide_dir, slide_file) = path.rsplit_once('/').unwrap_or(("ppt/slides", &path));
        let slide_rels_path = format!("{slide_dir}/_rels/{slide_file}.rels");
        let mut notes_path: Option<String> = None;
        if let Ok(sr_xml) = safe_read_zip_text(&mut archive, &slide_rels_path, &mut total) {
            for rel in parse_ooxml_rels(&sr_xml)? {
                if !rel.external
                    && rel.rel_type.ends_with("/notesSlide")
                    && let Some(resolved) = resolve_ooxml_target(slide_dir, &rel.target)
                {
                    notes_path = Some(resolved);
                    break;
                }
            }
        }
        let np = notes_path.unwrap_or_else(|| format!("ppt/notesSlides/notesSlide{idx}.xml"));
        let notes = match safe_read_zip_text(&mut archive, &np, &mut total) {
            Ok(nx) => extract_drawing_paragraphs(&nx)?.join("\n"),
            Err(VellumError::Security(e)) => return Err(VellumError::Security(e)),
            Err(_) => String::new(),
        };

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
    write_odf_zip(
        b"application/vnd.oasis.opendocument.presentation",
        &[
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("content.xml", content_xml.as_bytes()),
        ],
    )
}

pub fn import_odp(bytes: &[u8]) -> Result<Vec<SlideTextData>> {
    let _audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;
    let xml = safe_read_zip_text(&mut archive, "content.xml", &mut total)?;
    let mut r = Reader::from_str(&xml);
    let mut events = 0usize;
    let mut slides = Vec::new();
    let mut cur_texts: Vec<String> = Vec::new();
    let mut cur_notes: Vec<String> = Vec::new();
    let mut in_notes = false;
    let mut in_p = false;
    let mut cur = String::new();

    loop {
        match read_xml_event(&mut r, &mut events, "ODP")? {
            Event::Start(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "page" => {
                        cur_texts.clear();
                        cur_notes.clear();
                    }
                    "notes" => in_notes = true,
                    "p" | "h" => {
                        in_p = true;
                        cur.clear();
                    }
                    _ => {}
                }
            }
            Event::Empty(e) if in_p => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "s" => {
                        let count = odf_space_count(e.attributes().flatten());
                        cur.extend(std::iter::repeat_n(' ', count));
                    }
                    "tab" => cur.push('\t'),
                    "line-break" => cur.push('\n'),
                    _ => {}
                }
            }
            Event::Text(t) if in_p => cur.push_str(&xml_text_unescape(&t)),
            Event::CData(c) if in_p => cur.push_str(&xml_cdata_text(&c)),
            Event::GeneralRef(gr) if in_p => cur.push_str(&decode_general_ref(&gr)),
            Event::End(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "p" | "h" => {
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
                    "notes" => in_notes = false,
                    "page" => {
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
                }
            }
            Event::Eof => break,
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
    let mut events = 0usize;
    let mut out = Vec::new();
    let mut in_text = false;
    let mut script_depth = 0usize;
    let mut tx = 0.0f32;
    let mut ty = 0.0f32;
    let mut tbuf = String::new();

    loop {
        events = events.saturating_add(1);
        if events > MAX_XML_EVENTS {
            break;
        }
        match r.read_event() {
            Ok(Event::DocType(_)) => continue,
            Ok(Event::Start(e)) => {
                let qn = e.name();
                let n = local_name(qn.as_ref());
                if n.eq_ignore_ascii_case("script") {
                    script_depth += 1;
                    continue;
                }
                if script_depth > 0 {
                    continue;
                }
                match n {
                    "rect" => out.push(parse_svg_rect(e.attributes().flatten())),
                    "line" => out.push(parse_svg_line(e.attributes().flatten())),
                    "text" => {
                        in_text = true;
                        tbuf.clear();
                        tx = 0.0;
                        ty = 0.0;
                        for a in e.attributes().flatten() {
                            if a.key.as_ref().to_ascii_lowercase().starts_with("on") {
                                continue;
                            }
                            match a.key.as_ref() {
                                "x" => tx = a.value.parse().unwrap_or(0.0),
                                "y" => ty = a.value.parse().unwrap_or(0.0),
                                _ => {}
                            }
                        }
                    }
                    // Safely ignore circle/ellipse/polygon and unknown elements without corrupting state.
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let qn = e.name();
                let n = local_name(qn.as_ref());
                if script_depth > 0 || n.eq_ignore_ascii_case("script") {
                    continue;
                }
                match n {
                    "rect" => out.push(parse_svg_rect(e.attributes().flatten())),
                    "line" => out.push(parse_svg_line(e.attributes().flatten())),
                    // Empty `<text/>` must NOT set `in_text = true`.
                    _ => {}
                }
            }
            Ok(Event::Text(t)) if in_text && script_depth == 0 => {
                tbuf.push_str(&xml_text_unescape(&t));
            }
            Ok(Event::CData(c)) if in_text && script_depth == 0 => {
                tbuf.push_str(&xml_cdata_text(&c));
            }
            Ok(Event::GeneralRef(gr)) if in_text && script_depth == 0 => {
                tbuf.push_str(&decode_general_ref(&gr));
            }
            Ok(Event::End(e)) => {
                let qn = e.name();
                let n = local_name(qn.as_ref());
                if n.eq_ignore_ascii_case("script") {
                    script_depth = script_depth.saturating_sub(1);
                } else if n == "text" && in_text && script_depth == 0 {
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
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn parse_svg_rect<'a>(
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
) -> SvgElement {
    let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 100.0, 40.0);
    let (mut fill, mut stroke) = (None, None);
    for a in attrs {
        if a.key.as_ref().to_ascii_lowercase().starts_with("on") {
            continue;
        }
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
    SvgElement::Rect {
        x,
        y,
        w,
        h,
        fill,
        stroke,
    }
}

fn parse_svg_line<'a>(
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
) -> SvgElement {
    let (mut x1, mut y1, mut x2, mut y2) = (0.0, 0.0, 0.0, 0.0);
    let mut stroke = None;
    for a in attrs {
        if a.key.as_ref().to_ascii_lowercase().starts_with("on") {
            continue;
        }
        match a.key.as_ref() {
            "x1" => x1 = a.value.parse().unwrap_or(0.0),
            "y1" => y1 = a.value.parse().unwrap_or(0.0),
            "x2" => x2 = a.value.parse().unwrap_or(0.0),
            "y2" => y2 = a.value.parse().unwrap_or(0.0),
            "stroke" => stroke = Some(a.value.into_owned()),
            _ => {}
        }
    }
    SvgElement::Line {
        x1,
        y1,
        x2,
        y2,
        stroke,
    }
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

fn sanitize_header_value(val: &str) -> String {
    val.chars().filter(|&c| c != '\r' && c != '\n').collect()
}

fn sanitize_mbox_sender(from: &str) -> String {
    let cleaned: String = from
        .chars()
        .filter(|&c| c != '\r' && c != '\n')
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .collect();
    if cleaned.is_empty() {
        "local@vellum".to_string()
    } else {
        cleaned
    }
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | val as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

pub(crate) fn decode_quoted_printable(input: &str, underscore_is_space: bool) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'=' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < bytes.len() && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 2 < bytes.len()
                && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
            {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
            out.push(b'=');
            i += 1;
        } else if underscore_is_space && b == b'_' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(b);
            i += 1;
        }
    }
    out
}

fn decode_rfc2047_word(token: &str) -> Option<String> {
    let inner = token.strip_prefix("=?")?.strip_suffix("?=")?;
    let mut parts = inner.splitn(3, '?');
    let charset = parts.next()?.to_ascii_lowercase();
    let encoding = parts.next()?.to_ascii_uppercase();
    let payload = parts.next()?;
    let bytes = match encoding.as_str() {
        "B" => decode_base64(payload)?,
        "Q" => decode_quoted_printable(payload, true),
        _ => return None,
    };
    match charset.as_str() {
        "utf-8" | "utf8" => Some(String::from_utf8_lossy(&bytes).into_owned()),
        "iso-8859-1" | "latin1" | "us-ascii" | "ascii" => {
            Some(bytes.into_iter().map(|b| b as char).collect())
        }
        _ => None,
    }
}

pub(crate) fn decode_rfc2047(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    let mut prev_was_encoded = false;
    while let Some(start) = rest.find("=?") {
        let between = &rest[..start];
        let after_start = &rest[start..];
        // Find end `?=` after the three `?` delimiters (`=?charset?enc?text?=`).
        let mut q_count = 0usize;
        let mut end_pos = None;
        let bytes = after_start.as_bytes();
        let mut i = 2;
        while i < bytes.len() {
            if bytes[i] == b'?' {
                q_count += 1;
                if q_count >= 3 && i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    end_pos = Some(i + 2);
                    break;
                }
            }
            i += 1;
        }
        if let Some(ep) = end_pos {
            let word = &after_start[..ep];
            if let Some(decoded) = decode_rfc2047_word(word) {
                if !(prev_was_encoded && between.chars().all(|c| c.is_whitespace())) {
                    out.push_str(between);
                }
                out.push_str(&decoded);
                prev_was_encoded = true;
                rest = &after_start[ep..];
                continue;
            }
            out.push_str(between);
            out.push_str(word);
            prev_was_encoded = false;
            rest = &after_start[ep..];
        } else {
            out.push_str(rest);
            return out;
        }
    }
    out.push_str(rest);
    out
}

pub fn export_eml(msg: &EmailRecord) -> String {
    let mut out = String::new();
    out.push_str(&format!("From: {}\r\n", sanitize_header_value(&msg.from)));
    out.push_str(&format!("To: {}\r\n", sanitize_header_value(&msg.to)));
    out.push_str(&format!(
        "Subject: {}\r\n",
        sanitize_header_value(&msg.subject)
    ));
    out.push_str(&format!("Date: {}\r\n", sanitize_header_value(&msg.date)));
    if !msg.message_id.is_empty() {
        out.push_str(&format!(
            "Message-ID: {}\r\n",
            sanitize_header_value(&msg.message_id)
        ));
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

    // Unfold RFC 5322 continuation header lines (leading space or tab).
    let mut unfolded_headers: Vec<String> = Vec::new();
    for line in header_part.lines() {
        if (line.starts_with(' ') || line.starts_with('\t'))
            && let Some(prev) = unfolded_headers.last_mut()
        {
            prev.push(' ');
            prev.push_str(line.trim());
        } else {
            unfolded_headers.push(line.to_string());
        }
    }

    let mut is_quoted_printable = false;
    let mut rec = EmailRecord {
        from: String::new(),
        to: String::new(),
        subject: String::new(),
        date: String::new(),
        message_id: String::new(),
        body: String::new(),
        attachments: Vec::new(),
    };
    for line in &unfolded_headers {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let raw_val = v.trim();
            match key.as_str() {
                "from" => rec.from = decode_rfc2047(raw_val),
                "to" => rec.to = decode_rfc2047(raw_val),
                "subject" => rec.subject = decode_rfc2047(raw_val),
                "date" => rec.date = raw_val.to_string(),
                "message-id" => rec.message_id = raw_val.to_string(),
                "content-transfer-encoding" => {
                    if raw_val.eq_ignore_ascii_case("quoted-printable") {
                        is_quoted_printable = true;
                    }
                }
                _ => {}
            }
        }
    }
    let body_trimmed = body_part.trim_end();
    rec.body = if is_quoted_printable {
        String::from_utf8_lossy(&decode_quoted_printable(body_trimmed, false)).into_owned()
    } else {
        body_trimmed.to_string()
    };

    for line in body_part.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("content-disposition:") {
            let rest = &line["content-disposition:".len()..];
            let rest_lower = rest.to_ascii_lowercase();
            if let Some(idx) = rest_lower.find("filename=") {
                let fname = rest[idx + 9..]
                    .trim()
                    .trim_matches('"')
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !fname.is_empty() {
                    rec.attachments.push(decode_rfc2047(fname));
                }
            }
        }
    }
    rec
}

pub fn export_mbox(messages: &[EmailRecord]) -> String {
    let mut out = String::new();
    for m in messages {
        let sender = sanitize_mbox_sender(&m.from);
        let date = if m.date.is_empty() {
            "Thu Jan 01 00:00:00 2026".to_string()
        } else {
            sanitize_header_value(&m.date)
        };
        out.push_str(&format!("From {sender} {date}\n"));
        let eml = export_eml(m).replace("\r\n", "\n");
        for line in eml.lines() {
            // MBOXRD: prepend '>' to any line matching `^*>*From `.
            if line.trim_start_matches('>').starts_with("From ") {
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
        // MBOXRD unescaping: strip exactly one leading '>' when matching `^>+From `.
        if line.starts_with('>') && line.trim_start_matches('>').starts_with("From ") {
            current.push_str(&line[1..]);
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

    fn write_raw_zip_unchecked(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, data) in entries {
                writer.start_file(*name, opts).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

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

    // ========================================================================
    // Wave 1 Security & Format Fidelity Tests
    // ========================================================================

    #[test]
    fn xlsx_oom_bomb_rejected_with_security_error() {
        let bomb_sheet = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1048576"><c r="XFD1048576"><v>1</v></c></row></sheetData>
</worksheet>"#;
        let wb = br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Bomb" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
        let bytes = write_zip_entries(&[
            ("xl/workbook.xml", wb),
            ("xl/worksheets/sheet1.xml", bomb_sheet),
        ])
        .unwrap();
        let err = import_xlsx(&bytes).unwrap_err();
        assert!(matches!(err, VellumError::Security(_)), "got: {err:?}");
    }

    #[test]
    fn parse_a1_rejects_malformed_and_overflow_refs() {
        assert_eq!(parse_a1("A1"), Some((0, 0)));
        assert_eq!(parse_a1("Z10"), Some((9, 25)));
        assert_eq!(parse_a1("AA1"), Some((0, 26)));
        assert_eq!(parse_a1("A1B2"), None);
        assert_eq!(parse_a1("1A"), None);
        assert_eq!(parse_a1("A0"), None);
        assert_eq!(parse_a1(""), None);
        assert_eq!(parse_a1("ZZZZZZZZZZZZZZZZZZZ1"), None);
        assert_eq!(parse_a1("A999999999999999999999999999"), None);
    }

    #[test]
    fn zip_path_traversal_rejected_across_all_importers() {
        let evil = write_raw_zip_unchecked(&[
            ("../evil.txt", b"pwn"),
            ("word/document.xml", b"<w:document/>"),
            ("content.xml", b"<office:document-content/>"),
            ("xl/workbook.xml", b"<workbook/>"),
            ("ppt/presentation.xml", b"<p:presentation/>"),
        ]);
        assert!(matches!(
            audit_office_package(&evil),
            Err(VellumError::Security(_))
        ));
        assert!(matches!(
            import_docx_package(&evil),
            Err(VellumError::Security(_))
        ));
        assert!(matches!(import_odt(&evil), Err(VellumError::Security(_))));
        assert!(matches!(import_xlsx(&evil), Err(VellumError::Security(_))));
        assert!(matches!(import_ods(&evil), Err(VellumError::Security(_))));
        assert!(matches!(import_pptx(&evil), Err(VellumError::Security(_))));
        assert!(matches!(import_odp(&evil), Err(VellumError::Security(_))));
    }

    #[test]
    fn export_eml_strips_crlf_header_injection() {
        let eml = export_eml(&EmailRecord {
            from: "a@local\r\nBcc: evil@attacker".into(),
            to: "b@local\nCc: x@y".into(),
            subject: "Hi\r\nInjected: yes".into(),
            date: "2026-12-31\r\nX-Bad: 1".into(),
            message_id: "<1@local>\r\nX-ID: 2".into(),
            body: "Safe body".into(),
            attachments: vec![],
        });
        let (headers, body) = eml.split_once("\r\n\r\n").unwrap();
        assert_eq!(body.trim_end(), "Safe body");
        for line in headers.lines() {
            assert!(!line.starts_with("Bcc:"));
            assert!(!line.starts_with("Cc:"));
            assert!(!line.starts_with("Injected:"));
            assert!(!line.starts_with("X-Bad:"));
            assert!(!line.starts_with("X-ID:"));
        }
    }

    #[test]
    fn docx_bold_isolation_val_zero_rels_and_nested_table() {
        let doc_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:rPr><w:b/></w:rPr><w:t>Hot</w:t></w:r>
      <w:r><w:rPr><w:b w:val="0"/></w:rPr><w:t>Cold</w:t></w:r>
      <w:r><w:t xml:space="preserve">Plain</w:t><w:tab/><w:t>End</w:t></w:r>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc>
          <w:p><w:r><w:t>Outer1</w:t></w:r></w:p>
          <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Inner</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
          <w:p><w:r><w:t>Outer2</w:t></w:r></w:p>
        </w:tc>
        <w:tc><w:p><w:r><w:t>Right</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = write_zip_entries(&[("word/document.xml", doc_xml)]).unwrap();
        let pkg = import_docx_package(&bytes).unwrap();
        assert!(!pkg.paragraphs[0].bold, "paragraph itself must not be bold");
        assert!(pkg.paragraphs[0].runs[0].bold);
        assert!(!pkg.paragraphs[0].runs[1].bold);
        assert!(pkg.paragraphs[0].runs[2].text.contains('\t'));
        assert_eq!(pkg.tables.len(), 1);
        assert!(pkg.tables[0][0][0].contains("Outer1"));
        assert!(pkg.tables[0][0][0].contains("Inner"));
        assert!(pkg.tables[0][0][0].contains("Outer2"));
        assert_eq!(pkg.tables[0][0][1], "Right");

        let exported = export_docx_package(&RichDocPackage {
            paragraphs: vec![PlainParagraph::heading(1, "Title")],
            header_text: Some("Hdr".into()),
            footer_text: Some("Ftr".into()),
            ..Default::default()
        })
        .unwrap();
        let mut archive = open_safe_zip(&exported).unwrap();
        assert!(archive.by_name("word/styles.xml").is_ok());
        assert!(archive.by_name("word/numbering.xml").is_ok());
        assert!(archive.by_name("word/_rels/document.xml.rels").is_ok());
        assert!(archive.by_name("word/header1.xml").is_ok());
        assert!(archive.by_name("word/footer1.xml").is_ok());
    }

    #[test]
    fn xlsx_rels_order_sheet_name_sanitization_and_rph_skip() {
        let mut used = Vec::new();
        let n1 = sanitize_xlsx_sheet_name(
            "Q1:Sales/2026*VeryLongNameExceedingThirtyOneChars",
            &mut used,
        );
        let n2 = sanitize_xlsx_sheet_name(
            "Q1:Sales/2026*VeryLongNameExceedingThirtyOneChars",
            &mut used,
        );
        assert!(n1.chars().count() <= 31);
        assert!(n2.chars().count() <= 31);
        assert_ne!(n1.to_ascii_lowercase(), n2.to_ascii_lowercase());
        assert!(!n1.contains([':', '/', '*', '?', '[', ']', '\\']));

        let wb = br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Custom" sheetId="9" r:id="rId9"/></sheets>
</workbook>"#;
        let rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet9.xml"/>
</Relationships>"#;
        let ss = r#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="1" uniqueCount="1">
  <si><t>Tokyo</t><rPh sb="0" eb="2"><t>トウキョウ</t></rPh></si>
</sst>"#
            .as_bytes();
        let s9 = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row></sheetData>
</worksheet>"#;
        let bytes = write_zip_entries(&[
            ("xl/workbook.xml", wb),
            ("xl/_rels/workbook.xml.rels", rels),
            ("xl/sharedStrings.xml", ss),
            ("xl/worksheets/sheet9.xml", s9),
        ])
        .unwrap();
        let sheets = import_xlsx(&bytes).unwrap();
        assert_eq!(sheets.len(), 1);
        assert_eq!(sheets[0].name, "Custom");
        assert_eq!(sheets[0].rows[0][0], "Tokyo");
    }

    #[test]
    fn pptx_rels_order_notes_rel_and_multi_run_paragraphs() {
        let exported = export_pptx(&[SlideTextData {
            title: "T".into(),
            bullets: vec!["B1".into()],
            notes: "N1".into(),
        }])
        .unwrap();
        let mut archive = open_safe_zip(&exported).unwrap();
        assert!(archive.by_name("ppt/slides/_rels/slide1.xml.rels").is_ok());

        let pres = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rIdB"/><p:sldId id="257" r:id="rIdA"/></p:sldIdLst>
</p:presentation>"#;
        let pres_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdA" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rIdB" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#;
        let slide1 = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Second</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        let slide2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody>
    <a:p><a:r><a:t>First</a:t></a:r></a:p>
    <a:p><a:r><a:t>Hello </a:t></a:r><a:r><a:t>World</a:t></a:r></a:p>
  </p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        let slide2_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide9.xml"/>
</Relationships>"#;
        let notes9 = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Via rels</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:notes>"#;
        let bytes = write_zip_entries(&[
            ("ppt/presentation.xml", pres),
            ("ppt/_rels/presentation.xml.rels", pres_rels),
            ("ppt/slides/slide1.xml", slide1),
            ("ppt/slides/slide2.xml", slide2),
            ("ppt/slides/_rels/slide2.xml.rels", slide2_rels),
            ("ppt/notesSlides/notesSlide9.xml", notes9),
        ])
        .unwrap();
        let slides = import_pptx(&bytes).unwrap();
        assert_eq!(slides.len(), 2);
        assert_eq!(slides[0].title, "First");
        assert_eq!(slides[0].bullets, vec!["Hello World"]);
        assert_eq!(slides[0].notes, "Via rels");
        assert_eq!(slides[1].title, "Second");
    }

    #[test]
    fn odf_mimetype_first_stored_and_ods_repeats_and_formula() {
        let odt = export_odt(&[PlainParagraph::body("Hi")]).unwrap();
        let ods = export_ods(&[SheetData {
            name: "Calc".into(),
            rows: vec![vec!["1".into(), "=SUM(A1:A1)".into()]],
        }])
        .unwrap();
        let odp = export_odp(&[SlideTextData {
            title: "S".into(),
            bullets: vec![],
            notes: String::new(),
        }])
        .unwrap();

        for bytes in [&odt, &ods, &odp] {
            let mut archive = open_safe_zip(bytes).unwrap();
            let first = archive.by_index(0).unwrap();
            assert_eq!(first.name().unwrap(), "mimetype");
            assert_eq!(first.compression(), CompressionMethod::Stored);
        }

        let ods_back = import_ods(&ods).unwrap();
        assert_eq!(ods_back[0].rows[0][1], "=SUM(A1:A1)");

        let repeat_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body><office:spreadsheet>
    <table:table table:name="Rep">
      <table:table-row>
        <table:table-cell table:number-columns-repeated="2"><text:p>X</text:p></table:table-cell>
        <table:table-cell table:number-columns-repeated="1024"/>
      </table:table-row>
      <table:table-row table:number-rows-repeated="1048576"><table:table-cell/></table:table-row>
    </table:table>
  </office:spreadsheet></office:body>
</office:document-content>"#;
        let rep_zip = write_zip_entries(&[("content.xml", repeat_xml)]).unwrap();
        let rep_sheets = import_ods(&rep_zip).unwrap();
        assert_eq!(rep_sheets[0].rows.len(), 1);
        assert_eq!(rep_sheets[0].rows[0], vec!["X", "X"]);
    }

    #[test]
    fn rtf_unicode_and_cp1252_roundtrip() {
        let rtf = export_rtf(&[PlainParagraph::body("Café 😀")]);
        let back = import_rtf(&rtf);
        assert_eq!(back[0].text, "Café 😀");

        let cp = import_rtf("{\\rtf1\\ansi{\\fonttbl{\\f0 Arial;}}Price: \\'80 5\\par}");
        assert_eq!(cp[0].text, "Price: € 5");
    }

    #[test]
    fn svg_empty_text_and_script_skipped() {
        let svg = svg_document(
            200.0,
            100.0,
            "<text x=\"1\" y=\"2\"/><script>alert(1)</script><rect x=\"10\" y=\"20\" width=\"30\" height=\"40\" onclick=\"bad()\"/><text x=\"5\" y=\"6\">OK</text>",
        );
        let els = parse_svg_elements(&svg);
        assert_eq!(els.len(), 2);
        assert!(matches!(els[0], SvgElement::Rect { .. }));
        assert!(matches!(&els[1], SvgElement::Text { text, .. } if text == "OK"));
    }

    #[test]
    fn eml_folded_rfc2047_qp_and_mboxrd_roundtrip() {
        let raw = concat!(
            "From: =?UTF-8?Q?Jos=C3=A9?= <jose@local>\r\n",
            "To: team@local\r\n",
            "Subject: =?UTF-8?B?SGVsbG8=?=\r\n",
            " =?UTF-8?Q?_World?=\r\n",
            "Content-Transfer-Encoding: quoted-printable\r\n",
            "\r\n",
            "Caf=C3=A9 =\r\n",
            "line\r\n",
            "content-disposition: attachment; filename=\"report.pdf\"\r\n",
        );
        let rec = import_eml(raw);
        assert_eq!(rec.from, "José <jose@local>");
        assert_eq!(rec.subject, "Hello World");
        assert!(rec.body.contains("Café line"));
        assert_eq!(rec.attachments, vec!["report.pdf"]);

        let mbox = export_mbox(&[EmailRecord {
            from: "alice local".into(),
            to: "bob@local".into(),
            subject: "MBOXRD".into(),
            date: "2026-12-31".into(),
            message_id: "<m1@local>".into(),
            body: "From raw\n>From quoted\n>>From double".into(),
            attachments: vec![],
        }]);
        assert!(mbox.starts_with("From alice_local 2026-12-31\n"));
        let back = import_mbox(&mbox);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].body, "From raw\n>From quoted\n>>From double");
    }
}
