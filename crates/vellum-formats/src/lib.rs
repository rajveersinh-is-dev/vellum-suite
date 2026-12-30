//! Safe import/export codecs for Office Open XML (DOCX, XLSX, PPTX),
//! OpenDocument (ODT, ODS), RTF, TXT, CSV, and SVG.
//!
//! All untrusted archives are validated against path traversal, entry count
//! limits, single-entry byte limits, and total uncompressed size limits.
//! Macros and embedded executables are NEVER executed or extracted.

use quick_xml::Reader;
use quick_xml::events::Event;
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use vellum_core::{
    MAX_ARCHIVE_ENTRIES, MAX_ARCHIVE_ENTRY_BYTES, MAX_ARCHIVE_TOTAL_BYTES, Result, VellumError,
    csv_escape, csv_parse, validate_archive_member_path,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Safely reads an entry from a ZIP archive into UTF-8 text with size bounds.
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
            "Archive entry '{name}' exceeds max allowed size"
        )));
    }
    let mut buf = Vec::with_capacity((entry.size() as usize).min(1024 * 1024));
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

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Simple intermediate paragraph representation for DOCX/ODT/RTF/TXT codecs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainParagraph {
    pub text: String,
    pub heading_level: Option<u8>,
    pub bold: bool,
    pub italic: bool,
}

impl PlainParagraph {
    pub fn body(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            heading_level: None,
            bold: false,
            italic: false,
        }
    }

    pub fn heading(level: u8, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            heading_level: Some(level),
            bold: true,
            italic: false,
        }
    }
}

// ============================================================================
// DOCX (WordprocessingML)
// ============================================================================

pub fn export_docx(paragraphs: &[PlainParagraph]) -> Result<Vec<u8>> {
    let mut body = String::new();
    for p in paragraphs {
        body.push_str("<w:p>");
        if let Some(level) = p.heading_level {
            body.push_str(&format!(
                "<w:pPr><w:pStyle w:val=\"Heading{level}\"/></w:pPr>"
            ));
        }
        body.push_str("<w:r>");
        if p.bold || p.italic {
            body.push_str("<w:rPr>");
            if p.bold {
                body.push_str("<w:b/>");
            }
            if p.italic {
                body.push_str("<w:i/>");
            }
            body.push_str("</w:rPr>");
        }
        body.push_str(&format!(
            "<w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
            xml_escape(&p.text)
        ));
    }

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>{body}<w:sectPr/></w:body>
</w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    write_zip_entries(&[
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
    ])
}

pub fn import_docx(bytes: &[u8]) -> Result<Vec<PlainParagraph>> {
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;
    let xml = safe_read_zip_text(&mut archive, "word/document.xml", &mut total)?;
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(false);

    let mut paragraphs = Vec::new();
    let mut cur_text = String::new();
    let mut cur_heading: Option<u8> = None;
    let mut cur_bold = false;
    let mut cur_italic = false;
    let mut in_text = false;
    let mut in_p = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                if name.ends_with(":p") || name == "p" {
                    in_p = true;
                    cur_text.clear();
                    cur_heading = None;
                    cur_bold = false;
                    cur_italic = false;
                } else if name.ends_with(":t") || name == "t" {
                    in_text = true;
                } else if name.ends_with(":pStyle") || name == "pStyle" {
                    for attr in e.attributes().flatten() {
                        let v = String::from_utf8_lossy(&attr.value);
                        if let Some(num) =
                            v.strip_prefix("Heading").and_then(|s| s.parse::<u8>().ok())
                        {
                            cur_heading = Some(num);
                        }
                    }
                } else if name.ends_with(":b") || name == "b" {
                    cur_bold = true;
                } else if name.ends_with(":i") || name == "i" {
                    cur_italic = true;
                }
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                if name.ends_with(":pStyle") || name == "pStyle" {
                    for attr in e.attributes().flatten() {
                        let v = String::from_utf8_lossy(&attr.value);
                        if let Some(num) =
                            v.strip_prefix("Heading").and_then(|s| s.parse::<u8>().ok())
                        {
                            cur_heading = Some(num);
                        }
                    }
                } else if name.ends_with(":b") || name == "b" {
                    cur_bold = true;
                } else if name.ends_with(":i") || name == "i" {
                    cur_italic = true;
                } else if name.ends_with(":br") || name == "br" {
                    cur_text.push('\n');
                }
            }
            Ok(Event::Text(t)) if in_text => {
                if let Ok(decoded) = t.decode() {
                    cur_text.push_str(&decoded);
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                if name.ends_with(":t") || name == "t" {
                    in_text = false;
                } else if (name.ends_with(":p") || name == "p") && in_p {
                    in_p = false;
                    paragraphs.push(PlainParagraph {
                        text: std::mem::take(&mut cur_text),
                        heading_level: cur_heading,
                        bold: cur_bold,
                        italic: cur_italic,
                    });
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(VellumError::Format(format!("DOCX XML parse error: {e}"))),
            _ => {}
        }
    }
    Ok(paragraphs)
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
                let n = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                if n == "text:p" {
                    in_block = true;
                    cur.clear();
                    cur_heading = None;
                } else if n == "text:h" {
                    in_block = true;
                    cur.clear();
                    cur_heading = Some(1);
                    for a in e.attributes().flatten() {
                        if a.key.as_ref().ends_with(b"outline-level") {
                            if let Ok(lvl) = String::from_utf8_lossy(&a.value).parse::<u8>() {
                                cur_heading = Some(lvl);
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(t)) if in_block => {
                if let Ok(decoded) = t.decode() {
                    cur.push_str(&decoded);
                }
            }
            Ok(Event::End(e)) => {
                let n = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                if (n == "text:p" || n == "text:h") && in_block {
                    in_block = false;
                    out.push(PlainParagraph {
                        text: std::mem::take(&mut cur),
                        heading_level: cur_heading,
                        bold: cur_heading.is_some(),
                        italic: false,
                    });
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
                    // skip optional numeric arg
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
// XLSX (SpreadsheetML) + ODS + CSV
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

    // Optional shared strings table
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
                            let n = e.name().as_ref().to_vec();
                            if n.ends_with(b"si") {
                                in_si = true;
                                cur.clear();
                            }
                            if n.ends_with(b":t") || n == b"t" {
                                in_t = true;
                            }
                        }
                        Ok(Event::Text(t)) if in_t && in_si => {
                            if let Ok(d) = t.decode() {
                                cur.push_str(&d);
                            }
                        }
                        Ok(Event::End(e)) => {
                            let n = e.name().as_ref().to_vec();
                            if n.ends_with(b":t") || n == b"t" {
                                in_t = false;
                            }
                            if n.ends_with(b"si") {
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

    // Parse sheet names from workbook.xml
    let mut sheet_names = Vec::new();
    if let Ok(wb_xml) = safe_read_zip_text(&mut archive, "xl/workbook.xml", &mut total) {
        let mut r = Reader::from_str(&wb_xml);
        loop {
            match r.read_event() {
                Ok(Event::Empty(e)) | Ok(Event::Start(e))
                    if e.name().as_ref().ends_with(b"sheet") =>
                {
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == b"name" {
                            sheet_names.push(String::from_utf8_lossy(&a.value).into_owned());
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
                    let n = e.name().as_ref().to_vec();
                    if n == b"c" {
                        cur_addr.clear();
                        cur_type.clear();
                        cur_val.clear();
                        cur_formula = None;
                        for a in e.attributes().flatten() {
                            if a.key.as_ref() == b"r" {
                                cur_addr = String::from_utf8_lossy(&a.value).into_owned();
                            } else if a.key.as_ref() == b"t" {
                                cur_type = String::from_utf8_lossy(&a.value).into_owned();
                            }
                        }
                    } else if n == b"v" {
                        in_v = true;
                    } else if n == b"t" {
                        in_t = true;
                    } else if n == b"f" {
                        in_f = true;
                    }
                }
                Ok(Event::Text(t)) if in_v || in_t || in_f => {
                    if let Ok(d) = t.decode() {
                        if in_f {
                            cur_formula = Some(format!("={d}"));
                        } else {
                            cur_val.push_str(&d);
                        }
                    }
                }
                Ok(Event::End(e)) => {
                    let n = e.name().as_ref().to_vec();
                    if n == b"v" {
                        in_v = false;
                    } else if n == b"t" {
                        in_t = false;
                    } else if n == b"f" {
                        in_f = false;
                    } else if n == b"c" {
                        if let Some((row, col)) = parse_a1(&cur_addr) {
                            let final_val = if let Some(f) = cur_formula.take() {
                                f
                            } else if cur_type == "s" {
                                cur_val
                                    .trim()
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|idx| shared_strings.get(idx).cloned())
                                    .unwrap_or(cur_val.clone())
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
// PPTX (PresentationML) - slide text round-trip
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
    for idx in 1..=256 {
        let path = format!("ppt/slides/slide{idx}.xml");
        let Ok(xml) = safe_read_zip_text(&mut archive, &path, &mut total) else {
            break;
        };
        let mut r = Reader::from_str(&xml);
        let mut texts = Vec::new();
        let mut in_t = false;
        let mut cur = String::new();
        loop {
            match r.read_event() {
                Ok(Event::Start(e))
                    if e.name().as_ref().ends_with(b":t") || e.name().as_ref() == b"t" =>
                {
                    in_t = true;
                    cur.clear();
                }
                Ok(Event::Text(t)) if in_t => {
                    if let Ok(d) = t.decode() {
                        cur.push_str(&d);
                    }
                }
                Ok(Event::End(e))
                    if e.name().as_ref().ends_with(b":t") || e.name().as_ref() == b"t" =>
                {
                    in_t = false;
                    let s = cur.trim().to_string();
                    if !s.is_empty() {
                        texts.push(s);
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        let title = if texts.is_empty() {
            format!("Slide {idx}")
        } else {
            texts.remove(0)
        };
        slides.push(SlideTextData {
            title,
            bullets: texts,
            notes: String::new(),
        });
    }
    Ok(slides)
}

// ============================================================================
// SVG helper for Vellum Flow diagram export
// ============================================================================

pub fn svg_document(width: f32, height: f32, body: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">\n{body}\n</svg>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docx_roundtrip() {
        let src = vec![
            PlainParagraph::heading(1, "Quarterly Plan"),
            PlainParagraph::body("All offline, zero telemetry."),
        ];
        let bytes = export_docx(&src).unwrap();
        let parsed = import_docx(&bytes).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].text, "Quarterly Plan");
        assert_eq!(parsed[0].heading_level, Some(1));
        assert_eq!(parsed[1].text, "All offline, zero telemetry.");
    }

    #[test]
    fn odt_roundtrip() {
        let src = vec![
            PlainParagraph::heading(2, "Overview"),
            PlainParagraph::body("OpenDocument works offline."),
        ];
        let bytes = export_odt(&src).unwrap();
        let parsed = import_odt(&bytes).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].heading_level, Some(2));
        assert_eq!(parsed[1].text, "OpenDocument works offline.");
    }

    #[test]
    fn xlsx_roundtrip() {
        let sheets = vec![SheetData {
            name: "Budget".into(),
            rows: vec![
                vec!["Item".into(), "Cost".into()],
                vec!["Hosting".into(), "0".into()],
                vec!["Total".into(), "=SUM(B2:B2)".into()],
            ],
        }];
        let bytes = export_xlsx(&sheets).unwrap();
        let parsed = import_xlsx(&bytes).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "Budget");
        assert_eq!(parsed[0].rows[1][0], "Hosting");
        assert_eq!(parsed[0].rows[2][1], "=SUM(B2:B2)");
    }

    #[test]
    fn pptx_roundtrip() {
        let slides = vec![SlideTextData {
            title: "Vellum Deck".into(),
            bullets: vec!["Fast".into(), "Offline".into()],
            notes: String::new(),
        }];
        let bytes = export_pptx(&slides).unwrap();
        let parsed = import_pptx(&bytes).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].title, "Vellum Deck");
        assert_eq!(parsed[0].bullets, vec!["Fast", "Offline"]);
    }

    #[test]
    fn rtf_roundtrip() {
        let src = vec![PlainParagraph::body("Hello RTF world")];
        let rtf = export_rtf(&src);
        let parsed = import_rtf(&rtf);
        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].text.contains("Hello RTF world"));
    }
}
