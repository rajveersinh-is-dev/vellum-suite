//! RFC 2045 multipart MIME parsing with bounded binary attachment extraction,
//! plus vCard 3.0/4.0 and iCalendar (`.ics`) codecs.

use crate::{decode_quoted_printable, decode_rfc2047};
use serde::{Deserialize, Serialize};
use vellum_core::{Result, VellumError};

/// Maximum nesting depth allowed for multipart MIME messages.
pub const MAX_MIME_DEPTH: usize = 16;
/// Maximum total number of MIME parts processed in a single message.
pub const MAX_MIME_PARTS: usize = 256;
/// Maximum decoded size of a single MIME attachment (32 MiB).
pub const MAX_MIME_ATTACHMENT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum combined decoded size of all attachments in a message (64 MiB).
pub const MAX_MIME_TOTAL_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;
/// Maximum length of a sanitized attachment filename in bytes/chars.
const MAX_FILENAME_LEN: usize = 128;

// ============================================================================
// Base64 helpers (pure Rust, bounded decoding)
// ============================================================================

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes raw bytes into standard RFC 4648 base64 with `=` padding.
pub fn encode_base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() {
            input[i + 1] as u32
        } else {
            0
        };
        let b2 = if i + 2 < input.len() {
            input[i + 2] as u32
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < input.len() {
            out.push(B64_TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(B64_TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

/// Encodes raw bytes into base64 wrapped at `line_width` chars using CRLF.
pub fn encode_base64_wrapped(input: &[u8], line_width: usize) -> String {
    let raw = encode_base64(input);
    if line_width == 0 || raw.len() <= line_width {
        return raw;
    }
    let mut out = String::with_capacity(raw.len() + (raw.len() / line_width) * 2);
    for (idx, chunk) in raw.as_bytes().chunks(line_width).enumerate() {
        if idx > 0 {
            out.push_str("\r\n");
        }
        // Base64 alphabet is strictly ASCII.
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
    }
    out
}

fn decode_base64_bounded(input: &str, max_bytes: usize) -> Result<Vec<u8>> {
    let est = (input.len() / 4)
        .saturating_mul(3)
        .min(max_bytes)
        .min(65_536);
    let mut out = Vec::with_capacity(est);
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
            _ => {
                return Err(VellumError::Format(
                    "Invalid character in base64 MIME payload".into(),
                ));
            }
        };
        buf = (buf << 6) | val as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if out.len() >= max_bytes {
                return Err(VellumError::Security(format!(
                    "MIME base64 payload exceeds maximum allowed size ({max_bytes} bytes)"
                )));
            }
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

// ============================================================================
// Filename sanitization
// ============================================================================

/// Sanitizes an untrusted MIME attachment filename by stripping directory
/// traversal segments, path separators, control characters, and leading dots.
pub fn sanitize_attachment_filename(raw: &str) -> String {
    let decoded = decode_rfc2047(raw);
    let without_ctrl: String = decoded
        .chars()
        .filter(|&c| !c.is_control() && c != '\0')
        .collect();
    // Take only the final path component across both POSIX and Windows separators.
    let basename = without_ctrl
        .rsplit(['/', '\\'])
        .find(|seg| {
            let t = seg.trim();
            !t.is_empty() && t != "." && t != ".."
        })
        .unwrap_or("");
    let cleaned: String = basename
        .chars()
        .map(|c| match c {
            ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            other => other,
        })
        .collect();
    // Collapse any embedded parent-dir token left over from malformed headers.
    let cleaned = if let Some((_, tail)) = cleaned.rsplit_once("..") {
        tail.trim_start_matches(['/', '\\', '.', ' ']).to_string()
    } else {
        cleaned
    };
    let trimmed = cleaned.trim().trim_start_matches('.').trim();
    if trimmed.is_empty() || trimmed == ".." || trimmed == "." {
        return "attachment.bin".to_string();
    }
    let truncated: String = trimmed.chars().take(MAX_FILENAME_LEN).collect();
    let final_name = truncated.trim_end_matches(['.', ' ']);
    if final_name.is_empty() {
        "attachment.bin".to_string()
    } else {
        final_name.to_string()
    }
}

// ============================================================================
// RFC 2045 Multipart MIME Parser
// ============================================================================

/// A decoded binary attachment extracted from a MIME message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MimeAttachment {
    pub filename: String,
    pub content_type: String,
    pub content_id: Option<String>,
    pub is_inline: bool,
    pub data: Vec<u8>,
}

/// Structured result of parsing an RFC 5322 / RFC 2045 MIME message.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ParsedMimeMessage {
    pub from: String,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub date: String,
    pub message_id: String,
    pub text_body: Option<String>,
    pub html_body: Option<String>,
    pub attachments: Vec<MimeAttachment>,
    pub warnings: Vec<String>,
}

struct MimeContext {
    part_count: usize,
    total_attachment_bytes: usize,
}

#[derive(Debug, Default)]
struct ParsedContentHeader {
    value: String,
    params: Vec<(String, String)>,
}

impl ParsedContentHeader {
    fn param(&self, key: &str) -> Option<&str> {
        let lower = key.to_ascii_lowercase();
        self.params
            .iter()
            .find(|(k, _)| *k == lower)
            .map(|(_, v)| v.as_str())
    }
}

fn unfold_headers(header_part: &str) -> Vec<(String, String)> {
    let mut raw_lines: Vec<String> = Vec::new();
    for line in header_part.lines() {
        if (line.starts_with(' ') || line.starts_with('\t'))
            && let Some(prev) = raw_lines.last_mut()
        {
            prev.push(' ');
            prev.push_str(line.trim());
        } else if !line.is_empty() {
            raw_lines.push(line.to_string());
        }
    }
    let mut headers = Vec::with_capacity(raw_lines.len());
    for line in raw_lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    headers
}

fn split_mime_params(raw: &str) -> ParsedContentHeader {
    let mut segments = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => {
                in_quotes = !in_quotes;
                cur.push(ch);
            }
            ';' if !in_quotes => {
                segments.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    segments.push(cur);

    let value = segments
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let mut params = Vec::new();
    for seg in segments.iter().skip(1) {
        if let Some((k, v)) = seg.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            let unquoted = val
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(val)
                .to_string();
            if !key.is_empty() {
                params.push((key, unquoted));
            }
        }
    }
    ParsedContentHeader { value, params }
}

fn get_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn split_multipart_body<'a>(body: &'a str, boundary: &str) -> Vec<&'a str> {
    let delimiter = format!("--{boundary}");
    let closing = format!("--{boundary}--");
    let mut parts = Vec::new();
    let mut in_part = false;
    let mut part_start = 0usize;
    let mut offset = 0usize;

    for raw_line in body.split_inclusive('\n') {
        let line_len = raw_line.len();
        let line = raw_line.trim_end_matches('\n').trim_end_matches('\r');
        if line == closing {
            if in_part {
                let slice = body[part_start..offset].trim_end_matches(['\r', '\n']);
                parts.push(slice);
            }
            break;
        }
        if line == delimiter {
            if in_part {
                let slice = body[part_start..offset].trim_end_matches(['\r', '\n']);
                parts.push(slice);
            }
            in_part = true;
            part_start = offset + line_len;
        }
        offset += line_len;
    }

    parts
}

fn decode_part_bytes(
    body: &str,
    transfer_encoding: &str,
    remaining_budget: usize,
) -> Result<Vec<u8>> {
    match transfer_encoding {
        "base64" => decode_base64_bounded(body, remaining_budget),
        "quoted-printable" => {
            let decoded = decode_quoted_printable(body, false);
            if decoded.len() > remaining_budget {
                return Err(VellumError::Security(format!(
                    "MIME quoted-printable payload exceeds maximum allowed size ({remaining_budget} bytes)"
                )));
            }
            Ok(decoded)
        }
        _ => {
            let bytes = body.as_bytes();
            if bytes.len() > remaining_budget {
                return Err(VellumError::Security(format!(
                    "MIME part payload exceeds maximum allowed size ({remaining_budget} bytes)"
                )));
            }
            Ok(bytes.to_vec())
        }
    }
}

fn decode_text_bytes(bytes: &[u8], charset: Option<&str>) -> String {
    match charset.map(|c| c.to_ascii_lowercase()).as_deref() {
        Some("iso-8859-1" | "latin1" | "us-ascii" | "ascii") => {
            bytes.iter().map(|&b| b as char).collect()
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn parse_mime_entity(
    raw: &str,
    depth: usize,
    ctx: &mut MimeContext,
    out: &mut ParsedMimeMessage,
    is_root: bool,
) -> Result<()> {
    if depth > MAX_MIME_DEPTH {
        return Err(VellumError::Security(format!(
            "MIME multipart nesting exceeded maximum depth ({MAX_MIME_DEPTH})"
        )));
    }
    ctx.part_count = ctx.part_count.saturating_add(1);
    if ctx.part_count > MAX_MIME_PARTS {
        return Err(VellumError::Security(format!(
            "MIME message exceeded maximum part count ({MAX_MIME_PARTS})"
        )));
    }

    let (header_part, body_part) = raw.split_once("\n\n").unwrap_or((raw, ""));
    let headers = unfold_headers(header_part);

    if is_root {
        for (k, v) in &headers {
            match k.as_str() {
                "from" => out.from = decode_rfc2047(v),
                "to" => out.to = decode_rfc2047(v),
                "cc" => out.cc = decode_rfc2047(v),
                "subject" => out.subject = decode_rfc2047(v),
                "date" => out.date = v.clone(),
                "message-id" => out.message_id = v.clone(),
                _ => {}
            }
        }
    }

    let ct = get_header(&headers, "content-type")
        .map(split_mime_params)
        .unwrap_or_else(|| ParsedContentHeader {
            value: "text/plain".to_string(),
            params: Vec::new(),
        });
    let cd = get_header(&headers, "content-disposition").map(split_mime_params);
    let transfer_encoding = get_header(&headers, "content-transfer-encoding")
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let content_id = get_header(&headers, "content-id")
        .map(|v| v.trim().trim_matches(['<', '>']).to_string())
        .filter(|s| !s.is_empty());

    if ct.value.starts_with("multipart/") {
        let Some(boundary) = ct.param("boundary") else {
            out.warnings
                .push(format!("Multipart entity '{}' missing boundary", ct.value));
            return Ok(());
        };
        if boundary.is_empty() {
            out.warnings.push(format!(
                "Multipart entity '{}' has empty boundary",
                ct.value
            ));
            return Ok(());
        }
        let subparts = split_multipart_body(body_part, boundary);
        for part in subparts {
            parse_mime_entity(part, depth + 1, ctx, out, false)?;
        }
        return Ok(());
    }

    let disposition_kind = cd.as_ref().map(|d| d.value.as_str()).unwrap_or("");
    let raw_filename = cd
        .as_ref()
        .and_then(|d| d.param("filename"))
        .or_else(|| ct.param("name"));
    let is_attachment = disposition_kind == "attachment"
        || raw_filename.is_some()
        || (disposition_kind == "inline" && content_id.is_some())
        || (!ct.value.is_empty() && !ct.value.starts_with("text/"));

    if is_attachment {
        let remaining_total =
            MAX_MIME_TOTAL_ATTACHMENT_BYTES.saturating_sub(ctx.total_attachment_bytes);
        let budget = remaining_total.min(MAX_MIME_ATTACHMENT_BYTES);
        let data = decode_part_bytes(body_part.trim_end(), &transfer_encoding, budget)?;
        ctx.total_attachment_bytes = ctx.total_attachment_bytes.saturating_add(data.len());
        let filename = sanitize_attachment_filename(raw_filename.unwrap_or("attachment.bin"));
        out.attachments.push(MimeAttachment {
            filename,
            content_type: if ct.value.is_empty() {
                "application/octet-stream".to_string()
            } else {
                ct.value
            },
            content_id,
            is_inline: disposition_kind == "inline",
            data,
        });
        return Ok(());
    }

    let body_trimmed = body_part.trim_end_matches(['\r', '\n']);
    let bytes = decode_part_bytes(body_trimmed, &transfer_encoding, MAX_MIME_ATTACHMENT_BYTES)?;
    let text = decode_text_bytes(&bytes, ct.param("charset"));
    if ct.value == "text/html" {
        if out.html_body.is_none() {
            out.html_body = Some(text);
        }
    } else if out.text_body.is_none() {
        out.text_body = Some(text);
    }
    Ok(())
}

/// Parses an RFC 5322 / RFC 2045 MIME message, supporting `multipart/mixed`,
/// `multipart/alternative`, `multipart/related`, nested multiparts (depth-guarded),
/// base64 and quoted-printable transfer encodings, and bounded binary attachment extraction.
pub fn parse_mime_message(raw: &str) -> Result<ParsedMimeMessage> {
    let normalized = raw.replace("\r\n", "\n");
    let mut ctx = MimeContext {
        part_count: 0,
        total_attachment_bytes: 0,
    };
    let mut out = ParsedMimeMessage::default();
    parse_mime_entity(&normalized, 0, &mut ctx, &mut out, true)?;
    Ok(out)
}

// ============================================================================
// Shared PIM unfolding / escaping helpers (vCard & iCalendar)
// ============================================================================

fn unfold_pim_lines(input: &str) -> Vec<String> {
    let normalized = input.replace("\r\n", "\n");
    let mut lines: Vec<String> = Vec::new();
    for line in normalized.lines() {
        if let Some(cont) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t'))
            && let Some(prev) = lines.last_mut()
        {
            prev.push_str(cont);
        } else {
            lines.push(line.to_string());
        }
    }
    lines
}

fn pim_unescape(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    let mut chars = val.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn pim_escape(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    for c in val.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\r' => {}
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

fn pim_strip_crlf(val: &str) -> String {
    val.chars().filter(|&c| c != '\r' && c != '\n').collect()
}

fn split_pim_property(line: &str) -> Option<(String, &str)> {
    let (left, val) = line.split_once(':')?;
    let name = left
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    Some((name, val))
}

// ============================================================================
// vCard 3.0 / 4.0 codec
// ============================================================================

/// Parsed vCard 3.0 / 4.0 contact entry.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VCard {
    pub version: String,
    pub fn_name: String,
    pub n: String,
    pub emails: Vec<String>,
    pub tels: Vec<String>,
    pub org: String,
    pub title: String,
    pub note: String,
}

/// Parses one or more vCard 3.0 / 4.0 records from text.
pub fn parse_vcards(input: &str) -> Vec<VCard> {
    let mut cards = Vec::new();
    let mut current: Option<VCard> = None;

    for line in unfold_pim_lines(input) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((name, val)) = split_pim_property(trimmed) else {
            continue;
        };
        match name.as_str() {
            "BEGIN" if val.trim().eq_ignore_ascii_case("VCARD") => {
                current = Some(VCard {
                    version: "3.0".to_string(),
                    ..Default::default()
                });
            }
            "END" if val.trim().eq_ignore_ascii_case("VCARD") => {
                if let Some(card) = current.take() {
                    cards.push(card);
                }
            }
            _ => {
                let Some(card) = &mut current else {
                    continue;
                };
                match name.as_str() {
                    "VERSION" => card.version = val.trim().to_string(),
                    "FN" => card.fn_name = pim_unescape(val),
                    "N" => card.n = pim_unescape(val),
                    "EMAIL" => {
                        let email = pim_unescape(val);
                        if !email.is_empty() {
                            card.emails.push(email);
                        }
                    }
                    "TEL" => {
                        let tel = pim_unescape(val);
                        if !tel.is_empty() {
                            card.tels.push(tel);
                        }
                    }
                    "ORG" => card.org = pim_unescape(val),
                    "TITLE" => card.title = pim_unescape(val),
                    "NOTE" => card.note = pim_unescape(val),
                    _ => {}
                }
            }
        }
    }
    cards
}

/// Serializes contacts as CRLF-delimited vCard records with escaping and CRLF injection guards.
pub fn export_vcards(cards: &[VCard]) -> String {
    let mut out = String::new();
    for card in cards {
        let version = if card.version.trim().is_empty() {
            "4.0".to_string()
        } else {
            pim_strip_crlf(card.version.trim())
        };
        out.push_str("BEGIN:VCARD\r\n");
        out.push_str(&format!("VERSION:{version}\r\n"));
        if !card.fn_name.is_empty() {
            out.push_str(&format!("FN:{}\r\n", pim_escape(&card.fn_name)));
        }
        if !card.n.is_empty() {
            out.push_str(&format!("N:{}\r\n", pim_escape(&card.n)));
        }
        for email in &card.emails {
            out.push_str(&format!("EMAIL:{}\r\n", pim_escape(email)));
        }
        for tel in &card.tels {
            out.push_str(&format!("TEL:{}\r\n", pim_escape(tel)));
        }
        if !card.org.is_empty() {
            out.push_str(&format!("ORG:{}\r\n", pim_escape(&card.org)));
        }
        if !card.title.is_empty() {
            out.push_str(&format!("TITLE:{}\r\n", pim_escape(&card.title)));
        }
        if !card.note.is_empty() {
            out.push_str(&format!("NOTE:{}\r\n", pim_escape(&card.note)));
        }
        out.push_str("END:VCARD\r\n");
    }
    out
}

// ============================================================================
// iCalendar (.ics) codec
// ============================================================================

/// Parsed iCalendar `VEVENT` entry.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IcalEvent {
    pub uid: String,
    pub summary: String,
    pub description: String,
    pub location: String,
    pub dtstart: String,
    pub dtend: String,
    pub rrule: String,
    pub status: String,
}

/// Parses `VEVENT` entries from an iCalendar (`.ics`) string.
pub fn parse_ical(input: &str) -> Vec<IcalEvent> {
    let mut events = Vec::new();
    let mut current: Option<IcalEvent> = None;

    for line in unfold_pim_lines(input) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((name, val)) = split_pim_property(trimmed) else {
            continue;
        };
        match name.as_str() {
            "BEGIN" if val.trim().eq_ignore_ascii_case("VEVENT") => {
                current = Some(IcalEvent::default());
            }
            "END" if val.trim().eq_ignore_ascii_case("VEVENT") => {
                if let Some(ev) = current.take() {
                    events.push(ev);
                }
            }
            _ => {
                let Some(ev) = &mut current else {
                    continue;
                };
                match name.as_str() {
                    "UID" => ev.uid = pim_unescape(val),
                    "SUMMARY" => ev.summary = pim_unescape(val),
                    "DESCRIPTION" => ev.description = pim_unescape(val),
                    "LOCATION" => ev.location = pim_unescape(val),
                    "DTSTART" => ev.dtstart = val.trim().to_string(),
                    "DTEND" => ev.dtend = val.trim().to_string(),
                    "RRULE" => ev.rrule = val.trim().to_string(),
                    "STATUS" => ev.status = pim_unescape(val),
                    _ => {}
                }
            }
        }
    }
    events
}

/// Serializes calendar events into an RFC 5545 `.ics` document with CRLF injection guards.
pub fn export_ical(events: &[IcalEvent]) -> String {
    let mut out = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Vellum Suite//EN\r\nCALSCALE:GREGORIAN\r\n",
    );
    for ev in events {
        out.push_str("BEGIN:VEVENT\r\n");
        if !ev.uid.is_empty() {
            out.push_str(&format!("UID:{}\r\n", pim_strip_crlf(&ev.uid)));
        }
        if !ev.summary.is_empty() {
            out.push_str(&format!("SUMMARY:{}\r\n", pim_escape(&ev.summary)));
        }
        if !ev.description.is_empty() {
            out.push_str(&format!("DESCRIPTION:{}\r\n", pim_escape(&ev.description)));
        }
        if !ev.location.is_empty() {
            out.push_str(&format!("LOCATION:{}\r\n", pim_escape(&ev.location)));
        }
        if !ev.dtstart.is_empty() {
            out.push_str(&format!("DTSTART:{}\r\n", pim_strip_crlf(&ev.dtstart)));
        }
        if !ev.dtend.is_empty() {
            out.push_str(&format!("DTEND:{}\r\n", pim_strip_crlf(&ev.dtend)));
        }
        if !ev.rrule.is_empty() {
            out.push_str(&format!("RRULE:{}\r\n", pim_strip_crlf(&ev.rrule)));
        }
        if !ev.status.is_empty() {
            out.push_str(&format!("STATUS:{}\r\n", pim_strip_crlf(&ev.status)));
        }
        out.push_str("END:VEVENT\r\n");
    }
    out.push_str("END:VCALENDAR\r\n");
    out
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_multipart_mime_extracts_text_html_and_binary_attachment() {
        let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x01, 0x02];
        let b64 = encode_base64(png_bytes);
        let raw = format!(
            "From: Alice <alice@local>\r\n\
             To: Bob <bob@local>\r\n\
             Cc: Team <team@local>\r\n\
             Subject: =?UTF-8?B?UmVwb3J0?=\r\n\
             Date: 2026-12-31\r\n\
             Message-ID: <m1@local>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"OUTER\"\r\n\
             \r\n\
             --OUTER\r\n\
             Content-Type: multipart/alternative; boundary=\"INNER\"\r\n\
             \r\n\
             --INNER\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: quoted-printable\r\n\
             \r\n\
             Caf=C3=A9 plain body\r\n\
             --INNER\r\n\
             Content-Type: text/html; charset=utf-8\r\n\
             \r\n\
             <p>Cafe <b>HTML</b></p>\r\n\
             --INNER--\r\n\
             --OUTER\r\n\
             Content-Type: image/png; name=\"../../evil\\..\\logo.png\"\r\n\
             Content-Disposition: attachment; filename=\"../../evil\\..\\logo.png\"\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             {b64}\r\n\
             --OUTER--\r\n"
        );

        let msg = parse_mime_message(&raw).unwrap();
        assert_eq!(msg.from, "Alice <alice@local>");
        assert_eq!(msg.cc, "Team <team@local>");
        assert_eq!(msg.subject, "Report");
        assert_eq!(msg.text_body.as_deref(), Some("Café plain body"));
        assert_eq!(msg.html_body.as_deref(), Some("<p>Cafe <b>HTML</b></p>"));
        assert_eq!(msg.attachments.len(), 1);
        assert_eq!(msg.attachments[0].filename, "logo.png");
        assert_eq!(msg.attachments[0].content_type, "image/png");
        assert_eq!(msg.attachments[0].data, png_bytes);
    }

    #[test]
    fn mime_deep_nesting_is_rejected_with_security_error() {
        let mut raw =
            String::from("From: a@local\r\nContent-Type: multipart/mixed; boundary=\"b0\"\r\n\r\n");
        for d in 0..=MAX_MIME_DEPTH + 1 {
            raw.push_str(&format!(
                "--b{d}\r\nContent-Type: multipart/mixed; boundary=\"b{}\"\r\n\r\n",
                d + 1
            ));
        }
        raw.push_str(&format!("--b{}--\r\n", MAX_MIME_DEPTH + 2));
        for d in (0..=MAX_MIME_DEPTH + 1).rev() {
            raw.push_str(&format!("--b{d}--\r\n"));
        }
        let err = parse_mime_message(&raw).unwrap_err();
        assert!(matches!(err, VellumError::Security(_)), "got: {err:?}");
    }

    #[test]
    fn sanitize_attachment_filename_blocks_traversal_and_controls() {
        assert_eq!(
            sanitize_attachment_filename("../../../etc/passwd"),
            "passwd"
        );
        assert_eq!(
            sanitize_attachment_filename("..\\..\\Windows\\System32\\cmd.exe"),
            "cmd.exe"
        );
        assert_eq!(sanitize_attachment_filename(".."), "attachment.bin");
        assert_eq!(
            sanitize_attachment_filename("my\r\nfile\0name.pdf"),
            "myfilename.pdf"
        );
        assert_eq!(sanitize_attachment_filename("   .hidden  "), "hidden");
    }

    #[test]
    fn base64_roundtrip_and_wrapped_encoding() {
        let data: Vec<u8> = (0u8..=255).collect();
        let wrapped = encode_base64_wrapped(&data, 76);
        assert!(wrapped.contains("\r\n"));
        let decoded = decode_base64_bounded(&wrapped, 1024).unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn vcard_roundtrip_unfolding_and_crlf_guard() {
        let cards = vec![VCard {
            version: "4.0".into(),
            fn_name: "Ada Lovelace, Jr.".into(),
            n: "Lovelace;Ada;;".into(),
            emails: vec!["ada@local".into(), "ada+work@local".into()],
            tels: vec!["+1-555-0100".into()],
            org: "Analytical;Engine".into(),
            title: "Engineer\r\nX-Injected: bad".into(),
            note: "Line 1\nLine 2, with; punctuation \\ slash".into(),
        }];
        let exported = export_vcards(&cards);
        assert!(!exported.contains("\r\nX-Injected:"));

        let parsed = parse_vcards(&exported);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].fn_name, "Ada Lovelace, Jr.");
        assert_eq!(parsed[0].emails.len(), 2);
        assert_eq!(parsed[0].org, "Analytical;Engine");
        assert_eq!(parsed[0].note, "Line 1\nLine 2, with; punctuation \\ slash");

        let folded = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Folded \r\n Name\r\nEMAIL;TYPE=WORK:w@local\r\nEND:VCARD\r\n";
        let fp = parse_vcards(folded);
        assert_eq!(fp[0].fn_name, "Folded Name");
        assert_eq!(fp[0].emails, vec!["w@local"]);
    }

    #[test]
    fn ical_roundtrip_unfolding_and_crlf_guard() {
        let events = vec![IcalEvent {
            uid: "evt-1@local\r\nATTENDEE:evil@local".into(),
            summary: "Team Sync, Q1".into(),
            description: "Agenda:\n1. Demo; review\n2. Ship".into(),
            location: "Room 42, Floor 3".into(),
            dtstart: "20261231T090000Z".into(),
            dtend: "20261231T100000Z".into(),
            rrule: "FREQ=WEEKLY;BYDAY=TH".into(),
            status: "CONFIRMED".into(),
        }];
        let exported = export_ical(&events);
        assert!(!exported.contains("\r\nATTENDEE:"));

        let parsed = parse_ical(&exported);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].summary, "Team Sync, Q1");
        assert_eq!(parsed[0].description, "Agenda:\n1. Demo; review\n2. Ship");
        assert_eq!(parsed[0].location, "Room 42, Floor 3");
        assert_eq!(parsed[0].rrule, "FREQ=WEEKLY;BYDAY=TH");
        assert_eq!(parsed[0].status, "CONFIRMED");

        let folded = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u1\r\nSUMMARY:Long \r\n Title\r\nDTSTART;VALUE=DATE:20261231\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let fp = parse_ical(folded);
        assert_eq!(fp[0].summary, "Long Title");
        assert_eq!(fp[0].dtstart, "20261231");
    }
}
