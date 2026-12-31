//! Rich semantic OOXML metadata extraction & export helpers for XLSX, DOCX, and PPTX.
//!
//! All helpers preserve strict archive path validation, XML event limits,
//! DOCTYPE rejection, and per-entry / total media byte limits.

use crate::{
    MAX_ZIP_COMPRESSION_RATIO, SheetData, ZIP_RATIO_CHECK_THRESHOLD, audit_office_package,
    col_to_a1, decode_general_ref, extract_drawing_paragraphs, local_name, open_safe_zip,
    parse_ooxml_rels, read_xml_event, resolve_ooxml_target, safe_read_zip_text,
    sanitize_xlsx_sheet_name, write_zip_entries, xml_cdata_text, xml_escape, xml_text_unescape,
};
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use vellum_core::{Result, VellumError, validate_archive_member_path};

/// Maximum single embedded media file size extracted from an OOXML package (16 MiB).
pub const MAX_MEDIA_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum combined embedded media size extracted from an OOXML package (64 MiB).
pub const MAX_MEDIA_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum number of embedded media entries processed per package.
pub const MAX_MEDIA_ENTRIES: usize = 256;

// ============================================================================
// Shared embedded media types & bounded extraction
// ============================================================================

/// Metadata summary for an embedded media file inside an OOXML archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddedMediaInfo {
    pub path: String,
    pub filename: String,
    pub declared_size: u64,
}

/// Extracted binary payload of an embedded media file inside an OOXML archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddedMedia {
    pub path: String,
    pub filename: String,
    pub byte_len: usize,
    pub data: Vec<u8>,
}

fn read_zip_entry_bytes_bounded<R: Read>(
    entry: &mut zip::read::ZipFile<'_, R>,
    name: &str,
    max_entry: u64,
    total_read: &mut u64,
    max_total: u64,
) -> Result<Vec<u8>> {
    let declared_size = entry.size();
    let compressed_size = entry.compressed_size();
    if declared_size > max_entry {
        return Err(VellumError::Security(format!(
            "Media entry '{name}' exceeds max allowed size ({declared_size} bytes)"
        )));
    }
    let cap = (declared_size as usize).min(1024 * 1024);
    let mut buf = Vec::with_capacity(cap);
    let mut limited = entry.by_ref().take(max_entry + 1);
    limited.read_to_end(&mut buf)?;
    let inflated = buf.len() as u64;
    if inflated > max_entry {
        return Err(VellumError::Security(format!(
            "Media entry '{name}' exceeded decompressed size limit"
        )));
    }
    if inflated > ZIP_RATIO_CHECK_THRESHOLD
        && inflated / compressed_size.max(1) > MAX_ZIP_COMPRESSION_RATIO
    {
        return Err(VellumError::Security(format!(
            "Media entry '{name}' exceeded safe compression ratio"
        )));
    }
    *total_read = total_read.saturating_add(inflated);
    if *total_read > max_total {
        return Err(VellumError::Security(
            "Embedded media exceeded total uncompressed size limit".into(),
        ));
    }
    Ok(buf)
}

fn list_media_entries(bytes: &[u8], prefix: &str) -> Result<Vec<EmbeddedMediaInfo>> {
    let mut archive = open_safe_zip(bytes)?;
    let mut out = Vec::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| VellumError::Format(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| VellumError::Format(e.to_string()))?
            .into_owned();
        validate_archive_member_path(&name)?;
        let lower = name.to_ascii_lowercase();
        if lower.starts_with(prefix) && !name.ends_with('/') {
            let filename = name.rsplit('/').next().unwrap_or(&name).to_string();
            out.push(EmbeddedMediaInfo {
                path: name,
                filename,
                declared_size: entry.size(),
            });
            if out.len() > MAX_MEDIA_ENTRIES {
                return Err(VellumError::Security(format!(
                    "Archive exceeds maximum embedded media count ({MAX_MEDIA_ENTRIES})"
                )));
            }
        }
    }
    Ok(out)
}

fn extract_media_entries(bytes: &[u8], prefix: &str) -> Result<Vec<EmbeddedMedia>> {
    let _audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut out = Vec::new();
    let mut total_read = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| VellumError::Format(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| VellumError::Format(e.to_string()))?
            .into_owned();
        validate_archive_member_path(&name)?;
        let lower = name.to_ascii_lowercase();
        if lower.starts_with(prefix) && !name.ends_with('/') {
            if out.len() >= MAX_MEDIA_ENTRIES {
                return Err(VellumError::Security(format!(
                    "Archive exceeds maximum embedded media count ({MAX_MEDIA_ENTRIES})"
                )));
            }
            let data = read_zip_entry_bytes_bounded(
                &mut entry,
                &name,
                MAX_MEDIA_ENTRY_BYTES,
                &mut total_read,
                MAX_MEDIA_TOTAL_BYTES,
            )?;
            let filename = name.rsplit('/').next().unwrap_or(&name).to_string();
            let byte_len = data.len();
            out.push(EmbeddedMedia {
                path: name,
                filename,
                byte_len,
                data,
            });
        }
    }
    Ok(out)
}

// ============================================================================
// XLSX rich metadata (styles, number formats, fills, borders, merges, freeze panes, autofilter)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct XlsxCellStyle {
    pub num_fmt_id: u32,
    pub num_fmt_code: Option<String>,
    pub font_id: u32,
    pub font_bold: bool,
    pub font_italic: bool,
    pub font_color: Option<String>,
    pub fill_id: u32,
    pub fill_pattern: Option<String>,
    pub fill_fg_color: Option<String>,
    pub border_id: u32,
    pub border_left: Option<String>,
    pub border_right: Option<String>,
    pub border_top: Option<String>,
    pub border_bottom: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct XlsxFreezePane {
    pub x_split: u32,
    pub y_split: u32,
    pub top_left_cell: String,
    pub active_pane: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct XlsxSheetMetadata {
    pub name: String,
    pub merged_cells: Vec<String>,
    pub freeze_pane: Option<XlsxFreezePane>,
    pub auto_filter: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct XlsxRichMetadata {
    pub num_fmts: BTreeMap<u32, String>,
    pub styles: Vec<XlsxCellStyle>,
    pub sheets: Vec<XlsxSheetMetadata>,
}

#[derive(Default)]
struct FontInfo {
    bold: bool,
    italic: bool,
    color: Option<String>,
}

#[derive(Default)]
struct FillInfo {
    pattern: Option<String>,
    fg_color: Option<String>,
}

#[derive(Default)]
struct BorderInfo {
    left: Option<String>,
    right: Option<String>,
    top: Option<String>,
    bottom: Option<String>,
}

fn parse_xlsx_styles(xml: &str) -> Result<(BTreeMap<u32, String>, Vec<XlsxCellStyle>)> {
    let mut r = Reader::from_str(xml);
    let mut events = 0usize;
    let mut num_fmts: BTreeMap<u32, String> = BTreeMap::new();
    let mut fonts: Vec<FontInfo> = Vec::new();
    let mut fills: Vec<FillInfo> = Vec::new();
    let mut borders: Vec<BorderInfo> = Vec::new();
    let mut raw_xfs: Vec<(u32, u32, u32, u32)> = Vec::new();

    let mut in_fonts = false;
    let mut in_fills = false;
    let mut in_borders = false;
    let mut in_cell_xfs = false;
    let mut cur_font: Option<FontInfo> = None;
    let mut cur_fill: Option<FillInfo> = None;
    let mut cur_border: Option<BorderInfo> = None;

    loop {
        match read_xml_event(&mut r, &mut events, "XLSX styles")? {
            Event::Start(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "numFmt" => {
                        let mut id = None;
                        let mut code = None;
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "numFmtId" => id = a.value.trim().parse::<u32>().ok(),
                                "formatCode" => code = Some(a.value.into_owned()),
                                _ => {}
                            }
                        }
                        if let (Some(i), Some(c)) = (id, code) {
                            num_fmts.insert(i, c);
                        }
                    }
                    "fonts" => in_fonts = true,
                    "font" if in_fonts => cur_font = Some(FontInfo::default()),
                    "b" if cur_font.is_some() => {
                        if let Some(f) = &mut cur_font {
                            f.bold = true;
                        }
                    }
                    "i" if cur_font.is_some() => {
                        if let Some(f) = &mut cur_font {
                            f.italic = true;
                        }
                    }
                    "color" if cur_font.is_some() => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "rgb"
                                && let Some(f) = &mut cur_font
                            {
                                f.color = Some(a.value.into_owned());
                            }
                        }
                    }
                    "fills" => in_fills = true,
                    "fill" if in_fills => cur_fill = Some(FillInfo::default()),
                    "patternFill" if cur_fill.is_some() => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "patternType"
                                && let Some(f) = &mut cur_fill
                            {
                                f.pattern = Some(a.value.into_owned());
                            }
                        }
                    }
                    "fgColor" if cur_fill.is_some() => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "rgb"
                                && let Some(f) = &mut cur_fill
                            {
                                f.fg_color = Some(a.value.into_owned());
                            }
                        }
                    }
                    "borders" => in_borders = true,
                    "border" if in_borders => cur_border = Some(BorderInfo::default()),
                    "left" | "right" | "top" | "bottom" if cur_border.is_some() => {
                        let side = local_name(qn.as_ref());
                        let mut style = None;
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "style" {
                                style = Some(a.value.into_owned());
                            }
                        }
                        if let Some(b) = &mut cur_border {
                            match side {
                                "left" => b.left = style,
                                "right" => b.right = style,
                                "top" => b.top = style,
                                "bottom" => b.bottom = style,
                                _ => {}
                            }
                        }
                    }
                    "cellXfs" => in_cell_xfs = true,
                    "xf" if in_cell_xfs => {
                        let (mut nf, mut fi, mut fl, mut bd) = (0u32, 0u32, 0u32, 0u32);
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "numFmtId" => nf = a.value.trim().parse().unwrap_or(0),
                                "fontId" => fi = a.value.trim().parse().unwrap_or(0),
                                "fillId" => fl = a.value.trim().parse().unwrap_or(0),
                                "borderId" => bd = a.value.trim().parse().unwrap_or(0),
                                _ => {}
                            }
                        }
                        raw_xfs.push((nf, fi, fl, bd));
                    }
                    _ => {}
                }
            }
            Event::Empty(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "numFmt" => {
                        let mut id = None;
                        let mut code = None;
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "numFmtId" => id = a.value.trim().parse::<u32>().ok(),
                                "formatCode" => code = Some(a.value.into_owned()),
                                _ => {}
                            }
                        }
                        if let (Some(i), Some(c)) = (id, code) {
                            num_fmts.insert(i, c);
                        }
                    }
                    "b" if cur_font.is_some() => {
                        if let Some(f) = &mut cur_font {
                            f.bold = true;
                        }
                    }
                    "i" if cur_font.is_some() => {
                        if let Some(f) = &mut cur_font {
                            f.italic = true;
                        }
                    }
                    "color" if cur_font.is_some() => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "rgb"
                                && let Some(f) = &mut cur_font
                            {
                                f.color = Some(a.value.into_owned());
                            }
                        }
                    }
                    "patternFill" if cur_fill.is_some() => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "patternType"
                                && let Some(f) = &mut cur_fill
                            {
                                f.pattern = Some(a.value.into_owned());
                            }
                        }
                    }
                    "fgColor" if cur_fill.is_some() => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "rgb"
                                && let Some(f) = &mut cur_fill
                            {
                                f.fg_color = Some(a.value.into_owned());
                            }
                        }
                    }
                    "left" | "right" | "top" | "bottom" if cur_border.is_some() => {
                        let side = local_name(qn.as_ref());
                        let mut style = None;
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "style" {
                                style = Some(a.value.into_owned());
                            }
                        }
                        if let Some(b) = &mut cur_border {
                            match side {
                                "left" => b.left = style,
                                "right" => b.right = style,
                                "top" => b.top = style,
                                "bottom" => b.bottom = style,
                                _ => {}
                            }
                        }
                    }
                    "xf" if in_cell_xfs => {
                        let (mut nf, mut fi, mut fl, mut bd) = (0u32, 0u32, 0u32, 0u32);
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "numFmtId" => nf = a.value.trim().parse().unwrap_or(0),
                                "fontId" => fi = a.value.trim().parse().unwrap_or(0),
                                "fillId" => fl = a.value.trim().parse().unwrap_or(0),
                                "borderId" => bd = a.value.trim().parse().unwrap_or(0),
                                _ => {}
                            }
                        }
                        raw_xfs.push((nf, fi, fl, bd));
                    }
                    _ => {}
                }
            }
            Event::End(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "font" => {
                        if let Some(f) = cur_font.take() {
                            fonts.push(f);
                        }
                    }
                    "fonts" => in_fonts = false,
                    "fill" => {
                        if let Some(f) = cur_fill.take() {
                            fills.push(f);
                        }
                    }
                    "fills" => in_fills = false,
                    "border" => {
                        if let Some(b) = cur_border.take() {
                            borders.push(b);
                        }
                    }
                    "borders" => in_borders = false,
                    "cellXfs" => in_cell_xfs = false,
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let styles = raw_xfs
        .into_iter()
        .map(|(nf, fi, fl, bd)| {
            let f = fonts.get(fi as usize);
            let fill = fills.get(fl as usize);
            let brd = borders.get(bd as usize);
            XlsxCellStyle {
                num_fmt_id: nf,
                num_fmt_code: num_fmts.get(&nf).cloned(),
                font_id: fi,
                font_bold: f.is_some_and(|x| x.bold),
                font_italic: f.is_some_and(|x| x.italic),
                font_color: f.and_then(|x| x.color.clone()),
                fill_id: fl,
                fill_pattern: fill.and_then(|x| x.pattern.clone()),
                fill_fg_color: fill.and_then(|x| x.fg_color.clone()),
                border_id: bd,
                border_left: brd.and_then(|x| x.left.clone()),
                border_right: brd.and_then(|x| x.right.clone()),
                border_top: brd.and_then(|x| x.top.clone()),
                border_bottom: brd.and_then(|x| x.bottom.clone()),
            }
        })
        .collect();
    Ok((num_fmts, styles))
}

fn parse_xlsx_sheet_meta(xml: &str, name: String) -> Result<XlsxSheetMetadata> {
    let mut r = Reader::from_str(xml);
    let mut events = 0usize;
    let mut meta = XlsxSheetMetadata {
        name,
        ..Default::default()
    };
    loop {
        match read_xml_event(&mut r, &mut events, "XLSX sheet metadata")? {
            Event::Start(e) | Event::Empty(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "mergeCell" => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "ref" {
                                meta.merged_cells.push(a.value.into_owned());
                            }
                        }
                    }
                    "pane" => {
                        let mut x_split = 0u32;
                        let mut y_split = 0u32;
                        let mut top_left_cell = String::new();
                        let mut active_pane = None;
                        let mut is_frozen = false;
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "xSplit" => x_split = a.value.trim().parse().unwrap_or(0),
                                "ySplit" => y_split = a.value.trim().parse().unwrap_or(0),
                                "topLeftCell" => top_left_cell = a.value.into_owned(),
                                "activePane" => active_pane = Some(a.value.into_owned()),
                                "state" => {
                                    is_frozen = a.value.trim().eq_ignore_ascii_case("frozen")
                                        || a.value.trim().eq_ignore_ascii_case("frozenSplit");
                                }
                                _ => {}
                            }
                        }
                        if is_frozen || x_split > 0 || y_split > 0 {
                            meta.freeze_pane = Some(XlsxFreezePane {
                                x_split,
                                y_split,
                                top_left_cell,
                                active_pane,
                            });
                        }
                    }
                    "autoFilter" => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "ref" {
                                meta.auto_filter = Some(a.value.into_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(meta)
}

/// Extracts XLSX styles, custom number formats, fills, borders, merged cells,
/// freeze panes, and auto-filter metadata with strict XML/OOM bounds.
pub fn extract_xlsx_rich_metadata(bytes: &[u8]) -> Result<XlsxRichMetadata> {
    let _audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;

    let (num_fmts, styles) = match safe_read_zip_text(&mut archive, "xl/styles.xml", &mut total) {
        Ok(xml) => parse_xlsx_styles(&xml)?,
        Err(VellumError::Security(e)) => return Err(VellumError::Security(e)),
        Err(_) => (BTreeMap::new(), Vec::new()),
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
                Event::Start(e) | Event::Empty(e) if local_name(e.name().as_ref()) == "sheet" => {
                    let mut name = String::new();
                    let mut rid = None;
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
        let name = if raw_name.is_empty() {
            format!("Sheet{}", i + 1)
        } else {
            raw_name
        };
        sheets.push(parse_xlsx_sheet_meta(&xml, name)?);
    }

    Ok(XlsxRichMetadata {
        num_fmts,
        styles,
        sheets,
    })
}

/// Exports an XLSX workbook preserving custom number formats, fills, borders,
/// merged cells, freeze panes, and auto-filters from `meta`.
pub fn export_xlsx_with_metadata(sheets: &[SheetData], meta: &XlsxRichMetadata) -> Result<Vec<u8>> {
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

        let sheet_meta = meta.sheets.get(i);
        let sheet_views = if let Some(fp) = sheet_meta.and_then(|m| m.freeze_pane.as_ref()) {
            let tlc = if fp.top_left_cell.is_empty() {
                "A1"
            } else {
                &fp.top_left_cell
            };
            let active = fp
                .active_pane
                .as_deref()
                .map(|p| format!(" activePane=\"{}\"", xml_escape(p)))
                .unwrap_or_default();
            format!(
                "<sheetViews><sheetView workbookViewId=\"0\"><pane xSplit=\"{}\" ySplit=\"{}\" topLeftCell=\"{}\"{active} state=\"frozen\"/></sheetView></sheetViews>",
                fp.x_split,
                fp.y_split,
                xml_escape(tlc)
            )
        } else {
            String::new()
        };

        let mut rows_xml = String::new();
        for (r, row) in sheet.rows.iter().enumerate() {
            let rn = r + 1;
            let style_attr = if r == 0 && meta.styles.len() > 1 {
                " s=\"1\""
            } else {
                ""
            };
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

        let auto_filter_xml = sheet_meta
            .and_then(|m| m.auto_filter.as_deref())
            .filter(|s| !s.is_empty())
            .map(|r| format!("<autoFilter ref=\"{}\"/>", xml_escape(r)))
            .unwrap_or_default();

        let merges_xml = sheet_meta
            .filter(|m| !m.merged_cells.is_empty())
            .map(|m| {
                let items: String = m
                    .merged_cells
                    .iter()
                    .map(|r| format!("<mergeCell ref=\"{}\"/>", xml_escape(r)))
                    .collect();
                format!(
                    "<mergeCells count=\"{}\">{items}</mergeCells>",
                    m.merged_cells.len()
                )
            })
            .unwrap_or_default();

        let s_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{sheet_views}<sheetData>{rows_xml}</sheetData>{auto_filter_xml}{merges_xml}</worksheet>"#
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

    let mut num_fmts_xml = String::new();
    if !meta.num_fmts.is_empty() {
        num_fmts_xml.push_str(&format!("<numFmts count=\"{}\">", meta.num_fmts.len()));
        for (id, code) in &meta.num_fmts {
            num_fmts_xml.push_str(&format!(
                "<numFmt numFmtId=\"{id}\" formatCode=\"{}\"/>",
                xml_escape(code)
            ));
        }
        num_fmts_xml.push_str("</numFmts>");
    }

    let (fonts_xml, fills_xml, borders_xml, xfs_xml) = if meta.styles.is_empty() {
        (
            "<fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>"
                .to_string(),
            "<fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills>"
                .to_string(),
            "<borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>"
                .to_string(),
            "<cellXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/></cellXfs>"
                .to_string(),
        )
    } else {
        let mut f_xml = format!("<fonts count=\"{}\">", meta.styles.len());
        let mut fl_xml = format!("<fills count=\"{}\">", meta.styles.len());
        let mut b_xml = format!("<borders count=\"{}\">", meta.styles.len());
        let mut x_xml = format!("<cellXfs count=\"{}\">", meta.styles.len());
        for (idx, st) in meta.styles.iter().enumerate() {
            f_xml.push_str("<font>");
            if st.font_bold {
                f_xml.push_str("<b/>");
            }
            if st.font_italic {
                f_xml.push_str("<i/>");
            }
            if let Some(c) = &st.font_color {
                f_xml.push_str(&format!("<color rgb=\"{}\"/>", xml_escape(c)));
            }
            f_xml.push_str("<sz val=\"11\"/><name val=\"Calibri\"/></font>");

            let pat = st.fill_pattern.as_deref().unwrap_or("none");
            if let Some(fg) = &st.fill_fg_color {
                fl_xml.push_str(&format!(
                    "<fill><patternFill patternType=\"{}\"><fgColor rgb=\"{}\"/></patternFill></fill>",
                    xml_escape(pat),
                    xml_escape(fg)
                ));
            } else {
                fl_xml.push_str(&format!(
                    "<fill><patternFill patternType=\"{}\"/></fill>",
                    xml_escape(pat)
                ));
            }

            let side_xml = |tag: &str, v: &Option<String>| match v {
                Some(s) => format!("<{tag} style=\"{}\"/>", xml_escape(s)),
                None => format!("<{tag}/>"),
            };
            b_xml.push_str(&format!(
                "<border>{}{}{}{}<diagonal/></border>",
                side_xml("left", &st.border_left),
                side_xml("right", &st.border_right),
                side_xml("top", &st.border_top),
                side_xml("bottom", &st.border_bottom),
            ));

            x_xml.push_str(&format!(
                "<xf numFmtId=\"{}\" fontId=\"{idx}\" fillId=\"{idx}\" borderId=\"{idx}\" xfId=\"0\"/>",
                st.num_fmt_id
            ));
        }
        f_xml.push_str("</fonts>");
        fl_xml.push_str("</fills>");
        b_xml.push_str("</borders>");
        x_xml.push_str("</cellXfs>");
        (f_xml, fl_xml, b_xml, x_xml)
    };

    let styles_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{num_fmts_xml}{fonts_xml}{fills_xml}{borders_xml}<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>{xfs_xml}</styleSheet>"#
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
    owned_files.push(("xl/styles.xml".into(), styles_xml.into_bytes()));
    owned_files.push(("xl/sharedStrings.xml".into(), ss_xml.into_bytes()));

    let refs: Vec<(&str, &[u8])> = owned_files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    write_zip_entries(&refs)
}

// ============================================================================
// DOCX rich metadata (comments, footnotes, hyperlinks, embedded media)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DocxComment {
    pub id: String,
    pub author: String,
    pub date: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DocxFootnote {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DocxHyperlink {
    pub rel_id: String,
    pub target: String,
    pub external: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DocxRichMetadata {
    pub comments: Vec<DocxComment>,
    pub footnotes: Vec<DocxFootnote>,
    pub hyperlinks: Vec<DocxHyperlink>,
    pub media: Vec<EmbeddedMediaInfo>,
}

fn parse_docx_comments(xml: &str) -> Result<Vec<DocxComment>> {
    let mut r = Reader::from_str(xml);
    let mut events = 0usize;
    let mut comments = Vec::new();
    let mut cur: Option<DocxComment> = None;
    let mut in_t = false;
    loop {
        match read_xml_event(&mut r, &mut events, "DOCX comments")? {
            Event::Start(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "comment" => {
                        let mut c = DocxComment::default();
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "id" => c.id = a.value.into_owned(),
                                "author" => c.author = a.value.into_owned(),
                                "date" => c.date = a.value.into_owned(),
                                _ => {}
                            }
                        }
                        cur = Some(c);
                    }
                    "t" if cur.is_some() => in_t = true,
                    _ => {}
                }
            }
            Event::Text(t) if in_t => {
                if let Some(c) = &mut cur {
                    c.text.push_str(&xml_text_unescape(&t));
                }
            }
            Event::CData(cd) if in_t => {
                if let Some(c) = &mut cur {
                    c.text.push_str(&xml_cdata_text(&cd));
                }
            }
            Event::GeneralRef(gr) if in_t => {
                if let Some(c) = &mut cur {
                    c.text.push_str(&decode_general_ref(&gr));
                }
            }
            Event::End(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "t" => in_t = false,
                    "comment" => {
                        if let Some(c) = cur.take() {
                            comments.push(c);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(comments)
}

fn parse_docx_footnotes(xml: &str) -> Result<Vec<DocxFootnote>> {
    let mut r = Reader::from_str(xml);
    let mut events = 0usize;
    let mut notes = Vec::new();
    let mut cur: Option<DocxFootnote> = None;
    let mut skip_note = false;
    let mut in_t = false;
    loop {
        match read_xml_event(&mut r, &mut events, "DOCX footnotes")? {
            Event::Start(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "footnote" => {
                        let mut id = String::new();
                        let mut note_type = String::new();
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "id" => id = a.value.into_owned(),
                                "type" => note_type = a.value.into_owned(),
                                _ => {}
                            }
                        }
                        skip_note =
                            note_type == "separator" || note_type == "continuationSeparator";
                        if !skip_note {
                            cur = Some(DocxFootnote {
                                id,
                                text: String::new(),
                            });
                        }
                    }
                    "t" if cur.is_some() && !skip_note => in_t = true,
                    _ => {}
                }
            }
            Event::Text(t) if in_t => {
                if let Some(n) = &mut cur {
                    n.text.push_str(&xml_text_unescape(&t));
                }
            }
            Event::CData(cd) if in_t => {
                if let Some(n) = &mut cur {
                    n.text.push_str(&xml_cdata_text(&cd));
                }
            }
            Event::GeneralRef(gr) if in_t => {
                if let Some(n) = &mut cur {
                    n.text.push_str(&decode_general_ref(&gr));
                }
            }
            Event::End(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "t" => in_t = false,
                    "footnote" => {
                        skip_note = false;
                        if let Some(n) = cur.take() {
                            notes.push(n);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(notes)
}

/// Extracts DOCX comments, footnotes, hyperlinks, and embedded media listings.
pub fn extract_docx_rich_metadata(bytes: &[u8]) -> Result<DocxRichMetadata> {
    let _audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;

    let comments = match safe_read_zip_text(&mut archive, "word/comments.xml", &mut total) {
        Ok(xml) => parse_docx_comments(&xml)?,
        Err(VellumError::Security(e)) => return Err(VellumError::Security(e)),
        Err(_) => Vec::new(),
    };
    let footnotes = match safe_read_zip_text(&mut archive, "word/footnotes.xml", &mut total) {
        Ok(xml) => parse_docx_footnotes(&xml)?,
        Err(VellumError::Security(e)) => return Err(VellumError::Security(e)),
        Err(_) => Vec::new(),
    };
    let mut hyperlinks = Vec::new();
    if let Ok(rels_xml) =
        safe_read_zip_text(&mut archive, "word/_rels/document.xml.rels", &mut total)
    {
        for rel in parse_ooxml_rels(&rels_xml)? {
            if rel.rel_type.ends_with("/hyperlink") {
                hyperlinks.push(DocxHyperlink {
                    rel_id: rel.id,
                    target: rel.target,
                    external: rel.external,
                });
            }
        }
    }
    let media = list_media_entries(bytes, "word/media/")?;
    Ok(DocxRichMetadata {
        comments,
        footnotes,
        hyperlinks,
        media,
    })
}

/// Extracts embedded media payloads from `word/media/*` with strict size bounds.
pub fn extract_docx_media(bytes: &[u8]) -> Result<Vec<EmbeddedMedia>> {
    extract_media_entries(bytes, "word/media/")
}

// ============================================================================
// PPTX rich metadata (speaker notes, shape geometry, theme colors, embedded media)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PptxShapeSummary {
    pub name: String,
    pub preset_geom: Option<String>,
    pub x: Option<i64>,
    pub y: Option<i64>,
    pub cx: Option<i64>,
    pub cy: Option<i64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PptxSlideRichInfo {
    pub index: usize,
    pub notes: String,
    pub shapes: Vec<PptxShapeSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PptxRichMetadata {
    pub theme_name: Option<String>,
    pub theme_colors: BTreeMap<String, String>,
    pub slides: Vec<PptxSlideRichInfo>,
    pub media: Vec<EmbeddedMediaInfo>,
}

fn parse_pptx_theme(xml: &str) -> Result<(Option<String>, BTreeMap<String, String>)> {
    let mut r = Reader::from_str(xml);
    let mut events = 0usize;
    let mut theme_name = None;
    let mut colors = BTreeMap::new();
    let mut in_clr_scheme = false;
    let mut cur_slot: Option<String> = None;

    loop {
        match read_xml_event(&mut r, &mut events, "PPTX theme")? {
            Event::Start(e) => {
                let qn = e.name();
                let lname = local_name(qn.as_ref());
                match lname {
                    "theme" => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "name" {
                                theme_name = Some(a.value.into_owned());
                            }
                        }
                    }
                    "clrScheme" => in_clr_scheme = true,
                    "srgbClr" | "sysClr" if in_clr_scheme && cur_slot.is_some() => {
                        let mut val = None;
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "val" if lname == "srgbClr" => val = Some(a.value.into_owned()),
                                "lastClr" if lname == "sysClr" => val = Some(a.value.into_owned()),
                                _ => {}
                            }
                        }
                        if let (Some(slot), Some(hex)) = (cur_slot.as_ref(), val) {
                            colors.insert(slot.clone(), hex);
                        }
                    }
                    _ if in_clr_scheme => cur_slot = Some(lname.to_string()),
                    _ => {}
                }
            }
            Event::Empty(e) if in_clr_scheme && cur_slot.is_some() => {
                let qn = e.name();
                let lname = local_name(qn.as_ref());
                if lname == "srgbClr" || lname == "sysClr" {
                    let mut val = None;
                    for a in e.attributes().flatten() {
                        match local_name(a.key.as_ref()) {
                            "val" if lname == "srgbClr" => val = Some(a.value.into_owned()),
                            "lastClr" if lname == "sysClr" => val = Some(a.value.into_owned()),
                            _ => {}
                        }
                    }
                    if let (Some(slot), Some(hex)) = (cur_slot.as_ref(), val) {
                        colors.insert(slot.clone(), hex);
                    }
                }
            }
            Event::End(e) => {
                let qn = e.name();
                let lname = local_name(qn.as_ref());
                if lname == "clrScheme" {
                    in_clr_scheme = false;
                    cur_slot = None;
                } else if cur_slot.as_deref() == Some(lname) {
                    cur_slot = None;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok((theme_name, colors))
}

fn parse_pptx_shapes(xml: &str) -> Result<Vec<PptxShapeSummary>> {
    let mut r = Reader::from_str(xml);
    let mut events = 0usize;
    let mut shapes = Vec::new();
    let mut cur: Option<PptxShapeSummary> = None;
    let mut in_t = false;

    loop {
        match read_xml_event(&mut r, &mut events, "PPTX slide shapes")? {
            Event::Start(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "sp" => cur = Some(PptxShapeSummary::default()),
                    "cNvPr" if cur.is_some() => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "name"
                                && let Some(s) = &mut cur
                            {
                                s.name = a.value.into_owned();
                            }
                        }
                    }
                    "prstGeom" if cur.is_some() => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "prst"
                                && let Some(s) = &mut cur
                            {
                                s.preset_geom = Some(a.value.into_owned());
                            }
                        }
                    }
                    "off" if cur.is_some() => {
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "x" => {
                                    if let Some(s) = &mut cur {
                                        s.x = a.value.trim().parse().ok();
                                    }
                                }
                                "y" => {
                                    if let Some(s) = &mut cur {
                                        s.y = a.value.trim().parse().ok();
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    "ext" if cur.is_some() => {
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "cx" => {
                                    if let Some(s) = &mut cur {
                                        s.cx = a.value.trim().parse().ok();
                                    }
                                }
                                "cy" => {
                                    if let Some(s) = &mut cur {
                                        s.cy = a.value.trim().parse().ok();
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    "t" if cur.is_some() => in_t = true,
                    _ => {}
                }
            }
            Event::Empty(e) if cur.is_some() => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "cNvPr" => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "name"
                                && let Some(s) = &mut cur
                            {
                                s.name = a.value.into_owned();
                            }
                        }
                    }
                    "prstGeom" => {
                        for a in e.attributes().flatten() {
                            if local_name(a.key.as_ref()) == "prst"
                                && let Some(s) = &mut cur
                            {
                                s.preset_geom = Some(a.value.into_owned());
                            }
                        }
                    }
                    "off" => {
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "x" => {
                                    if let Some(s) = &mut cur {
                                        s.x = a.value.trim().parse().ok();
                                    }
                                }
                                "y" => {
                                    if let Some(s) = &mut cur {
                                        s.y = a.value.trim().parse().ok();
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    "ext" => {
                        for a in e.attributes().flatten() {
                            match local_name(a.key.as_ref()) {
                                "cx" => {
                                    if let Some(s) = &mut cur {
                                        s.cx = a.value.trim().parse().ok();
                                    }
                                }
                                "cy" => {
                                    if let Some(s) = &mut cur {
                                        s.cy = a.value.trim().parse().ok();
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(t) if in_t => {
                if let Some(s) = &mut cur {
                    s.text.push_str(&xml_text_unescape(&t));
                }
            }
            Event::CData(c) if in_t => {
                if let Some(s) = &mut cur {
                    s.text.push_str(&xml_cdata_text(&c));
                }
            }
            Event::GeneralRef(gr) if in_t => {
                if let Some(s) = &mut cur {
                    s.text.push_str(&decode_general_ref(&gr));
                }
            }
            Event::End(e) => {
                let qn = e.name();
                match local_name(qn.as_ref()) {
                    "t" => in_t = false,
                    "sp" => {
                        if let Some(s) = cur.take() {
                            shapes.push(s);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(shapes)
}

/// Extracts PPTX theme colors, slide shape/geometry summaries, speaker notes,
/// and embedded media listings.
pub fn extract_pptx_rich_metadata(bytes: &[u8]) -> Result<PptxRichMetadata> {
    let _audit = audit_office_package(bytes)?;
    let mut archive = open_safe_zip(bytes)?;
    let mut total = 0u64;

    let (theme_name, theme_colors) =
        match safe_read_zip_text(&mut archive, "ppt/theme/theme1.xml", &mut total) {
            Ok(xml) => parse_pptx_theme(&xml)?,
            Err(VellumError::Security(e)) => return Err(VellumError::Security(e)),
            Err(_) => (None, BTreeMap::new()),
        };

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

    let mut slides = Vec::new();
    for (i, path) in slide_paths.into_iter().enumerate() {
        let idx = i + 1;
        let xml = match safe_read_zip_text(&mut archive, &path, &mut total) {
            Ok(x) => x,
            Err(VellumError::Security(e)) => return Err(VellumError::Security(e)),
            Err(_) => continue,
        };
        let shapes = parse_pptx_shapes(&xml)?;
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
        slides.push(PptxSlideRichInfo {
            index: idx,
            notes,
            shapes,
        });
    }

    let media = list_media_entries(bytes, "ppt/media/")?;
    Ok(PptxRichMetadata {
        theme_name,
        theme_colors,
        slides,
        media,
    })
}

/// Extracts embedded media payloads from `ppt/media/*` with strict size bounds.
pub fn extract_pptx_media(bytes: &[u8]) -> Result<Vec<EmbeddedMedia>> {
    extract_media_entries(bytes, "ppt/media/")
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn raw_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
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
    fn xlsx_rich_metadata_roundtrip_styles_merges_freeze_and_autofilter() {
        let mut num_fmts = BTreeMap::new();
        num_fmts.insert(164, "$#,##0.00".to_string());
        let meta = XlsxRichMetadata {
            num_fmts,
            styles: vec![
                XlsxCellStyle {
                    num_fmt_id: 0,
                    fill_pattern: Some("none".into()),
                    ..Default::default()
                },
                XlsxCellStyle {
                    num_fmt_id: 164,
                    num_fmt_code: Some("$#,##0.00".into()),
                    font_id: 1,
                    font_bold: true,
                    font_italic: true,
                    font_color: Some("FF112233".into()),
                    fill_id: 1,
                    fill_pattern: Some("solid".into()),
                    fill_fg_color: Some("FFFFEE00".into()),
                    border_id: 1,
                    border_bottom: Some("thin".into()),
                    ..Default::default()
                },
            ],
            sheets: vec![XlsxSheetMetadata {
                name: "Summary".into(),
                merged_cells: vec!["A1:C1".into()],
                freeze_pane: Some(XlsxFreezePane {
                    x_split: 1,
                    y_split: 2,
                    top_left_cell: "B3".into(),
                    active_pane: Some("bottomRight".into()),
                }),
                auto_filter: Some("A2:C10".into()),
            }],
        };
        let sheets = vec![SheetData {
            name: "Summary".into(),
            rows: vec![
                vec!["Quarterly".into(), "".into(), "".into()],
                vec!["Item".into(), "Cost".into(), "Qty".into()],
                vec!["Server".into(), "125.5".into(), "2".into()],
            ],
        }];

        let bytes = export_xlsx_with_metadata(&sheets, &meta).unwrap();
        let back = extract_xlsx_rich_metadata(&bytes).unwrap();
        assert_eq!(
            back.num_fmts.get(&164).map(String::as_str),
            Some("$#,##0.00")
        );
        assert_eq!(back.styles.len(), 2);
        assert!(back.styles[1].font_bold);
        assert_eq!(back.styles[1].fill_fg_color.as_deref(), Some("FFFFEE00"));
        assert_eq!(back.styles[1].border_bottom.as_deref(), Some("thin"));
        assert_eq!(back.sheets[0].merged_cells, vec!["A1:C1"]);
        assert_eq!(back.sheets[0].auto_filter.as_deref(), Some("A2:C10"));
        let fp = back.sheets[0].freeze_pane.as_ref().unwrap();
        assert_eq!(fp.x_split, 1);
        assert_eq!(fp.y_split, 2);
        assert_eq!(fp.top_left_cell, "B3");
    }

    #[test]
    fn docx_rich_metadata_extracts_comments_footnotes_hyperlinks_and_media() {
        let comments = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="1" w:author="Ada" w:date="2026-12-31T10:00:00Z">
    <w:p><w:r><w:t>Tighten intro</w:t></w:r></w:p>
  </w:comment>
</w:comments>"#;
        let footnotes = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="-1" w:type="separator"><w:p/></w:footnote>
  <w:footnote w:id="1"><w:p><w:r><w:t>Citation 1</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;
        let rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org" TargetMode="External"/>
</Relationships>"#;
        let fake_img: &[u8] = b"\x89PNG\r\n\x1a\nDOCX";
        let bytes = write_zip_entries(&[
            ("word/document.xml", b"<w:document/>"),
            ("word/comments.xml", comments),
            ("word/footnotes.xml", footnotes),
            ("word/_rels/document.xml.rels", rels),
            ("word/media/image1.png", fake_img),
        ])
        .unwrap();

        let meta = extract_docx_rich_metadata(&bytes).unwrap();
        assert_eq!(meta.comments.len(), 1);
        assert_eq!(meta.comments[0].author, "Ada");
        assert_eq!(meta.comments[0].text, "Tighten intro");
        assert_eq!(meta.footnotes.len(), 1);
        assert_eq!(meta.footnotes[0].text, "Citation 1");
        assert_eq!(meta.hyperlinks.len(), 1);
        assert_eq!(meta.hyperlinks[0].target, "https://example.org");
        assert!(meta.hyperlinks[0].external);
        assert_eq!(meta.media.len(), 1);
        assert_eq!(meta.media[0].filename, "image1.png");

        let media = extract_docx_media(&bytes).unwrap();
        assert_eq!(media.len(), 1);
        assert_eq!(media[0].data, fake_img);
    }

    #[test]
    fn pptx_rich_metadata_extracts_theme_shapes_notes_and_media() {
        let pres = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>
</p:presentation>"#;
        let pres_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
        let theme = br#"<?xml version="1.0" encoding="UTF-8"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Vellum">
  <a:themeElements>
    <a:clrScheme name="Vellum">
      <a:accent1><a:srgbClr val="148076"/></a:accent1>
      <a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1>
    </a:clrScheme>
  </a:themeElements>
</a:theme>"#;
        let slide1 = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld><p:spTree>
    <p:sp>
      <p:nvSpPr><p:cNvPr id="2" name="TitleBox"/></p:nvSpPr>
      <p:spPr>
        <a:xfrm><a:off x="100" y="200"/><a:ext cx="3000" cy="500"/></a:xfrm>
        <a:prstGeom prst="roundRect"/>
      </p:spPr>
      <p:txBody><a:p><a:r><a:t>Hello Slide</a:t></a:r></a:p></p:txBody>
    </p:sp>
  </p:spTree></p:cSld>
</p:sld>"#;
        let notes1 = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Speaker cue</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:notes>"#;
        let fake_media = b"JPEGDATA";
        let bytes = write_zip_entries(&[
            ("ppt/presentation.xml", pres),
            ("ppt/_rels/presentation.xml.rels", pres_rels),
            ("ppt/theme/theme1.xml", theme),
            ("ppt/slides/slide1.xml", slide1),
            ("ppt/notesSlides/notesSlide1.xml", notes1),
            ("ppt/media/bg.jpg", fake_media),
        ])
        .unwrap();

        let meta = extract_pptx_rich_metadata(&bytes).unwrap();
        assert_eq!(meta.theme_name.as_deref(), Some("Vellum"));
        assert_eq!(
            meta.theme_colors.get("accent1").map(String::as_str),
            Some("148076")
        );
        assert_eq!(
            meta.theme_colors.get("dk1").map(String::as_str),
            Some("000000")
        );
        assert_eq!(meta.slides.len(), 1);
        assert_eq!(meta.slides[0].notes, "Speaker cue");
        assert_eq!(meta.slides[0].shapes.len(), 1);
        assert_eq!(meta.slides[0].shapes[0].name, "TitleBox");
        assert_eq!(
            meta.slides[0].shapes[0].preset_geom.as_deref(),
            Some("roundRect")
        );
        assert_eq!(meta.slides[0].shapes[0].x, Some(100));
        assert_eq!(meta.slides[0].shapes[0].cx, Some(3000));
        assert_eq!(meta.slides[0].shapes[0].text, "Hello Slide");

        let media = extract_pptx_media(&bytes).unwrap();
        assert_eq!(media.len(), 1);
        assert_eq!(media[0].data, fake_media);
    }

    #[test]
    fn ooxml_rich_rejects_malformed_xml_and_zip_traversal() {
        let truncated = write_zip_entries(&[
            ("word/document.xml", b"<w:document/>"),
            ("word/comments.xml", b"<w:comments><w:comment"),
        ])
        .unwrap();
        assert!(extract_docx_rich_metadata(&truncated).is_err());

        let doctype =
            write_zip_entries(&[("xl/styles.xml", b"<!DOCTYPE styleSheet><styleSheet/>")]).unwrap();
        assert!(matches!(
            extract_xlsx_rich_metadata(&doctype),
            Err(VellumError::Security(_))
        ));

        let evil = raw_zip(&[
            ("../escape.png", b"boom"),
            ("ppt/presentation.xml", b"<p:presentation/>"),
        ]);
        assert!(matches!(
            extract_pptx_rich_metadata(&evil),
            Err(VellumError::Security(_))
        ));
        assert!(matches!(
            extract_docx_media(&evil),
            Err(VellumError::Security(_))
        ));
    }
}
