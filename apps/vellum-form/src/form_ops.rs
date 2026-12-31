//! Offline desktop domain operations for Vellum Form:
//! - Extended field types (MultiSelect, LikertMatrix, Dropdown, FileRef) + validators
//! - Pure-Rust bounded-backtracking regex/pattern validator (zero external crates, ReDoS guard)
//! - Visual branching graph builder with cycle detection & unreachable question warnings
//! - Two-way formula-safe CSV & pure-Rust JSON response import/export
//! - Self-contained offline HTML5 form export (zero external deps, full XSS escaping)
//! - PDF summary report export powered by `vellum-pdf`
//! - Large-response-set virtualization range helper

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use vellum_core::{ChartKind, ChartSpec, ColorRgba, csv_escape_formula_safe, csv_parse};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage};

use super::FormProject;

// ============================================================================
// 1. Extended Field Types & Validators
// ============================================================================

/// Extended offline question/field types beyond basic text/choice/number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtendedFieldKind {
    MultiSelect {
        options: Vec<String>,
        min_select: Option<usize>,
        max_select: Option<usize>,
    },
    LikertMatrix {
        rows: Vec<String>,
        columns: Vec<String>,
    },
    Dropdown {
        options: Vec<String>,
        allow_other: bool,
    },
    FileRef {
        allowed_extensions: Vec<String>,
        max_size_bytes: Option<u64>,
    },
}

/// Validates a raw string answer against an `ExtendedFieldKind`.
///
/// Encoding conventions:
/// - `MultiSelect`: semicolon-separated option labels (e.g. `"Alpha; Beta"`)
/// - `LikertMatrix`: semicolon-separated `row=column` pairs (e.g. `"Speed=5; UI=4"`)
/// - `Dropdown`: exact option label, or any non-empty value if `allow_other` is true
/// - `FileRef`: filename/relative path optionally suffixed with `|<size_bytes>`
pub fn validate_extended_field(
    kind: &ExtendedFieldKind,
    raw_value: &str,
    required: bool,
) -> Result<(), String> {
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        return if required {
            Err("Field is required.".into())
        } else {
            Ok(())
        };
    }

    match kind {
        ExtendedFieldKind::MultiSelect {
            options,
            min_select,
            max_select,
        } => {
            let mut seen = HashSet::new();
            let mut selected = Vec::new();
            for part in trimmed.split(';') {
                let choice = part.trim();
                if choice.is_empty() {
                    continue;
                }
                if !options.iter().any(|o| o.trim() == choice) {
                    return Err(format!("Invalid MultiSelect option: '{choice}'."));
                }
                if seen.insert(choice.to_string()) {
                    selected.push(choice.to_string());
                }
            }
            if required && selected.is_empty() {
                return Err("Select at least one option.".into());
            }
            if let Some(min) = min_select
                && selected.len() < *min
            {
                return Err(format!("Select at least {min} option(s)."));
            }
            if let Some(max) = max_select
                && selected.len() > *max
            {
                return Err(format!("Select at most {max} option(s)."));
            }
            Ok(())
        }
        ExtendedFieldKind::LikertMatrix { rows, columns } => {
            let mut answered_rows = HashSet::new();
            for entry in trimmed.split([';', '\n']) {
                let item = entry.trim();
                if item.is_empty() {
                    continue;
                }
                let Some((row_raw, col_raw)) = item.split_once('=') else {
                    return Err(format!(
                        "Invalid LikertMatrix entry '{item}' (expected 'row=column')."
                    ));
                };
                let row = row_raw.trim();
                let col = col_raw.trim();
                if !rows.iter().any(|r| r.trim() == row) {
                    return Err(format!("Unknown LikertMatrix row: '{row}'."));
                }
                if !columns.iter().any(|c| c.trim() == col) {
                    return Err(format!(
                        "Unknown LikertMatrix column '{col}' for row '{row}'."
                    ));
                }
                answered_rows.insert(row.to_string());
            }
            if required {
                for r in rows {
                    if !answered_rows.contains(r.trim()) {
                        return Err(format!("LikertMatrix row '{r}' is required."));
                    }
                }
            }
            Ok(())
        }
        ExtendedFieldKind::Dropdown {
            options,
            allow_other,
        } => {
            if options.iter().any(|o| o.trim() == trimmed) || *allow_other {
                Ok(())
            } else {
                Err(format!("Value '{trimmed}' is not in the dropdown list."))
            }
        }
        ExtendedFieldKind::FileRef {
            allowed_extensions,
            max_size_bytes,
        } => {
            let (path_part, size_part) = match trimmed.split_once('|') {
                Some((p, s)) => (p.trim(), Some(s.trim())),
                None => (trimmed, None),
            };
            if path_part.is_empty() {
                return Err("File reference path cannot be empty.".into());
            }
            if path_part.chars().any(|c| c.is_control() || c == '\0') {
                return Err("File reference contains control characters.".into());
            }
            let segments: Vec<&str> = path_part.split(['/', '\\']).collect();
            if segments.contains(&"..") {
                return Err("File reference must not contain '..' path traversal.".into());
            }
            let filename = segments.last().copied().unwrap_or(path_part);
            if !allowed_extensions.is_empty() {
                let ext = filename
                    .rsplit_once('.')
                    .map(|(_, e)| e.to_ascii_lowercase())
                    .unwrap_or_default();
                let ok = allowed_extensions.iter().any(|allowed| {
                    allowed
                        .trim()
                        .trim_start_matches('.')
                        .eq_ignore_ascii_case(&ext)
                });
                if !ok {
                    return Err(format!("File extension '.{ext}' is not allowed."));
                }
            }
            if let Some(size_str) = size_part {
                let size: u64 = size_str
                    .parse()
                    .map_err(|_| format!("Invalid file size annotation '{size_str}'."))?;
                if let Some(max) = max_size_bytes
                    && size > *max
                {
                    return Err(format!(
                        "File size {size} bytes exceeds maximum {max} bytes."
                    ));
                }
            }
            Ok(())
        }
    }
}

// ============================================================================
// 2. Pure-Rust Lightweight Pattern Validator (Bounded Backtracking / ReDoS Guard)
// ============================================================================

const MAX_PATTERN_LEN: usize = 512;
const MAX_MATCH_STEPS: usize = 100_000;
const MAX_QUANTIFIER: usize = 10_000;

#[derive(Debug, Clone)]
enum CharClassItem {
    Single(char),
    Range(char, char),
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
}

#[derive(Debug, Clone)]
enum Atom {
    Any,
    StartAnchor,
    EndAnchor,
    Literal(char),
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
    Class {
        negated: bool,
        items: Vec<CharClassItem>,
    },
    Group(Vec<Vec<Piece>>),
}

#[derive(Debug, Clone)]
struct Piece {
    atom: Atom,
    min: usize,
    max: Option<usize>,
}

struct PatternParser<'a> {
    chars: Vec<char>,
    pos: usize,
    _raw: &'a str,
}

impl<'a> PatternParser<'a> {
    fn new(pattern: &'a str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            _raw: pattern,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_alternation(&mut self) -> Result<Vec<Vec<Piece>>, String> {
        let mut branches = Vec::new();
        branches.push(self.parse_sequence()?);
        while self.peek() == Some('|') {
            self.bump();
            branches.push(self.parse_sequence()?);
        }
        Ok(branches)
    }

    fn parse_sequence(&mut self) -> Result<Vec<Piece>, String> {
        let mut seq = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
            }
            let atom = match ch {
                '^' => {
                    self.bump();
                    Atom::StartAnchor
                }
                '$' => {
                    self.bump();
                    Atom::EndAnchor
                }
                '.' => {
                    self.bump();
                    Atom::Any
                }
                '(' => {
                    self.bump();
                    let inner = self.parse_alternation()?;
                    if self.bump() != Some(')') {
                        return Err("Unclosed '(' in pattern.".into());
                    }
                    Atom::Group(inner)
                }
                '[' => self.parse_char_class()?,
                '\\' => self.parse_escape()?,
                '*' | '+' | '?' => {
                    return Err(format!(
                        "Unexpected quantifier '{ch}' with no preceding atom."
                    ));
                }
                c => {
                    self.bump();
                    Atom::Literal(c)
                }
            };
            let (min, max) = self.parse_quantifier()?;
            if matches!(atom, Atom::StartAnchor | Atom::EndAnchor) && (min != 1 || max != Some(1)) {
                return Err("Anchors '^' and '$' cannot be quantified.".into());
            }
            seq.push(Piece { atom, min, max });
        }
        Ok(seq)
    }

    fn parse_escape(&mut self) -> Result<Atom, String> {
        self.bump(); // consume '\'
        let Some(esc) = self.bump() else {
            return Err("Dangling trailing '\\' in pattern.".into());
        };
        Ok(match esc {
            'd' => Atom::Digit,
            'D' => Atom::NonDigit,
            'w' => Atom::Word,
            'W' => Atom::NonWord,
            's' => Atom::Space,
            'S' => Atom::NonSpace,
            'n' => Atom::Literal('\n'),
            'r' => Atom::Literal('\r'),
            't' => Atom::Literal('\t'),
            other => Atom::Literal(other),
        })
    }

    fn parse_char_class(&mut self) -> Result<Atom, String> {
        self.bump(); // consume '['
        let negated = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        while let Some(ch) = self.peek() {
            if ch == ']' && !first {
                self.bump();
                return Ok(Atom::Class { negated, items });
            }
            first = false;
            if ch == '\\' {
                let esc = self.parse_escape()?;
                match esc {
                    Atom::Digit => items.push(CharClassItem::Digit),
                    Atom::NonDigit => items.push(CharClassItem::NonDigit),
                    Atom::Word => items.push(CharClassItem::Word),
                    Atom::NonWord => items.push(CharClassItem::NonWord),
                    Atom::Space => items.push(CharClassItem::Space),
                    Atom::NonSpace => items.push(CharClassItem::NonSpace),
                    Atom::Literal(c) => items.push(CharClassItem::Single(c)),
                    _ => {}
                }
                continue;
            }
            let start = self.bump().unwrap();
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&c| c != ']') {
                self.bump(); // consume '-'
                let end = self.bump().unwrap();
                if end < start {
                    return Err(format!("Invalid character range '{start}-{end}'."));
                }
                items.push(CharClassItem::Range(start, end));
            } else {
                items.push(CharClassItem::Single(start));
            }
        }
        Err("Unclosed '[' in character class.".into())
    }

    fn parse_quantifier(&mut self) -> Result<(usize, Option<usize>), String> {
        match self.peek() {
            Some('*') => {
                self.bump();
                Ok((0, None))
            }
            Some('+') => {
                self.bump();
                Ok((1, None))
            }
            Some('?') => {
                self.bump();
                Ok((0, Some(1)))
            }
            Some('{') => {
                let save = self.pos;
                self.bump(); // consume '{'
                let min_s = self.take_digits();
                if min_s.is_empty() {
                    self.pos = save;
                    return Ok((1, Some(1)));
                }
                let min: usize = min_s
                    .parse()
                    .map_err(|_| "Quantifier lower bound overflow.".to_string())?;
                if min > MAX_QUANTIFIER {
                    return Err(format!("Quantifier exceeds limit {MAX_QUANTIFIER}."));
                }
                match self.peek() {
                    Some('}') => {
                        self.bump();
                        Ok((min, Some(min)))
                    }
                    Some(',') => {
                        self.bump();
                        let max_s = self.take_digits();
                        if self.bump() != Some('}') {
                            return Err("Unclosed '{...}' quantifier.".into());
                        }
                        if max_s.is_empty() {
                            Ok((min, None))
                        } else {
                            let max: usize = max_s
                                .parse()
                                .map_err(|_| "Quantifier upper bound overflow.".to_string())?;
                            if max > MAX_QUANTIFIER {
                                return Err(format!("Quantifier exceeds limit {MAX_QUANTIFIER}."));
                            }
                            if max < min {
                                return Err(
                                    "Quantifier upper bound is less than lower bound.".into()
                                );
                            }
                            Ok((min, Some(max)))
                        }
                    }
                    _ => Err("Invalid '{...}' quantifier syntax.".into()),
                }
            }
            _ => Ok((1, Some(1))),
        }
    }

    fn take_digits(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                s.push(c);
                self.bump();
            } else {
                break;
            }
        }
        s
    }
}

fn char_matches_atom_single(ch: char, atom: &Atom) -> bool {
    match atom {
        Atom::Any => ch != '\n',
        Atom::Literal(c) => ch == *c,
        Atom::Digit => ch.is_ascii_digit(),
        Atom::NonDigit => !ch.is_ascii_digit(),
        Atom::Word => ch.is_ascii_alphanumeric() || ch == '_',
        Atom::NonWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
        Atom::Space => ch.is_whitespace(),
        Atom::NonSpace => !ch.is_whitespace(),
        Atom::Class { negated, items } => {
            let hit = items.iter().any(|item| match item {
                CharClassItem::Single(c) => ch == *c,
                CharClassItem::Range(a, b) => ch >= *a && ch <= *b,
                CharClassItem::Digit => ch.is_ascii_digit(),
                CharClassItem::NonDigit => !ch.is_ascii_digit(),
                CharClassItem::Word => ch.is_ascii_alphanumeric() || ch == '_',
                CharClassItem::NonWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
                CharClassItem::Space => ch.is_whitespace(),
                CharClassItem::NonSpace => !ch.is_whitespace(),
            });
            if *negated { !hit } else { hit }
        }
        Atom::StartAnchor | Atom::EndAnchor | Atom::Group(_) => false,
    }
}

fn step_budget(steps: &mut usize) -> Result<(), String> {
    *steps = steps.saturating_add(1);
    if *steps > MAX_MATCH_STEPS {
        Err("Pattern matching aborted: step limit exceeded (ReDoS guard).".into())
    } else {
        Ok(())
    }
}

fn match_sequence(
    pieces: &[Piece],
    p_idx: usize,
    text: &[char],
    t_idx: usize,
    steps: &mut usize,
) -> Result<Vec<usize>, String> {
    step_budget(steps)?;
    if p_idx >= pieces.len() {
        return Ok(vec![t_idx]);
    }
    let piece = &pieces[p_idx];
    let max_reps = piece.max.unwrap_or(text.len().saturating_sub(t_idx) + 1);

    // Collect reachable end positions after matching `piece` k times (min..=max).
    let mut current_positions = vec![t_idx];
    let mut valid_after_piece = Vec::new();
    if piece.min == 0 {
        valid_after_piece.push(t_idx);
    }

    for rep in 1..=max_reps {
        let mut next_positions = Vec::new();
        let mut seen = HashSet::new();
        for &pos in &current_positions {
            let ends = match_atom(&piece.atom, text, pos, steps)?;
            for end in ends {
                // Prevent zero-width infinite repetition loops.
                if end == pos && rep > piece.min && piece.max.is_none() {
                    continue;
                }
                if seen.insert(end) {
                    next_positions.push(end);
                }
            }
        }
        if next_positions.is_empty() {
            break;
        }
        if rep >= piece.min {
            valid_after_piece.extend_from_slice(&next_positions);
        }
        current_positions = next_positions;
    }

    // Deduplicate and try longer matches first (greedy).
    valid_after_piece.sort_unstable();
    valid_after_piece.dedup();
    valid_after_piece.reverse();

    let mut out = Vec::new();
    for pos in valid_after_piece {
        let tail = match_sequence(pieces, p_idx + 1, text, pos, steps)?;
        if !tail.is_empty() {
            out.extend(tail);
            if p_idx == 0 {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

fn match_atom(
    atom: &Atom,
    text: &[char],
    t_idx: usize,
    steps: &mut usize,
) -> Result<Vec<usize>, String> {
    step_budget(steps)?;
    match atom {
        Atom::StartAnchor => Ok(if t_idx == 0 { vec![0] } else { vec![] }),
        Atom::EndAnchor => Ok(if t_idx == text.len() {
            vec![t_idx]
        } else {
            vec![]
        }),
        Atom::Group(branches) => {
            let mut results = Vec::new();
            for branch in branches {
                let ends = match_sequence(branch, 0, text, t_idx, steps)?;
                results.extend(ends);
            }
            Ok(results)
        }
        other => {
            if let Some(&ch) = text.get(t_idx)
                && char_matches_atom_single(ch, other)
            {
                Ok(vec![t_idx + 1])
            } else {
                Ok(vec![])
            }
        }
    }
}

/// Validates `value` against a lightweight pure-Rust regex `pattern`.
///
/// Supports `^`, `$`, `.`, `[a-z]`/`[^...]`, `\d`/`\w`/`\s`, quantifiers
/// `*`/`+`/`?`/`{n,m}`, alternation `|`, grouping `(...)`, and backslash escaping.
/// Bounded by `MAX_MATCH_STEPS` to protect against catastrophic backtracking (ReDoS).
pub fn validate_pattern(value: &str, pattern: &str) -> Result<bool, String> {
    if pattern.chars().count() > MAX_PATTERN_LEN {
        return Err(format!(
            "Pattern exceeds maximum length of {MAX_PATTERN_LEN} chars."
        ));
    }
    let mut parser = PatternParser::new(pattern);
    let branches = parser.parse_alternation()?;
    if parser.pos < parser.chars.len() {
        return Err(format!(
            "Unexpected character '{}' in pattern.",
            parser.chars[parser.pos]
        ));
    }

    let text: Vec<char> = value.chars().collect();
    let mut steps = 0usize;
    for branch in &branches {
        let start_anchored = matches!(branch.first().map(|p| &p.atom), Some(Atom::StartAnchor));
        if start_anchored {
            if !match_sequence(branch, 0, &text, 0, &mut steps)?.is_empty() {
                return Ok(true);
            }
        } else {
            for start in 0..=text.len() {
                if !match_sequence(branch, 0, &text, start, &mut steps)?.is_empty() {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

// ============================================================================
// 3. Visual Branching Graph Builder
// ============================================================================

/// Directed conditional dependency edge from `from_question` to `to_question`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchEdge {
    pub from_question: usize,
    pub to_question: usize,
    pub condition_equals: String,
}

/// Analyzed branching graph with cycle detection and unreachable question warnings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchingGraph {
    pub node_count: usize,
    pub edges: Vec<BranchEdge>,
    pub cycles: Vec<Vec<usize>>,
    pub unreachable: Vec<usize>,
    pub warnings: Vec<String>,
}

/// Builds a visual branching graph for `form`, detecting cycles and unreachable questions.
pub fn build_branching_graph(form: &FormProject) -> BranchingGraph {
    let n = form.questions.len();
    let mut graph = BranchingGraph {
        node_count: n,
        ..Default::default()
    };
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut has_valid_parent = vec![false; n];
    let mut has_invalid_parent = vec![false; n];

    for (idx, q) in form.questions.iter().enumerate() {
        let Some(parent) = q.show_if_question else {
            continue;
        };
        if parent >= n {
            has_invalid_parent[idx] = true;
            graph.warnings.push(format!(
                "Q{} references out-of-bounds parent Q{}.",
                idx + 1,
                parent + 1
            ));
            continue;
        }
        has_valid_parent[idx] = true;
        adj[parent].push(idx);
        graph.edges.push(BranchEdge {
            from_question: parent,
            to_question: idx,
            condition_equals: q.show_if_equals.clone(),
        });
    }

    // 3-color DFS cycle detection: 0 = unvisited, 1 = visiting, 2 = done
    let mut color = vec![0u8; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut in_cycle = vec![false; n];

    fn dfs(
        u: usize,
        adj: &[Vec<usize>],
        color: &mut [u8],
        stack: &mut Vec<usize>,
        cycles: &mut Vec<Vec<usize>>,
        in_cycle: &mut [bool],
    ) {
        color[u] = 1;
        stack.push(u);
        for &v in &adj[u] {
            if color[v] == 0 {
                dfs(v, adj, color, stack, cycles, in_cycle);
            } else if color[v] == 1
                && let Some(pos) = stack.iter().position(|&x| x == v)
            {
                let cyc: Vec<usize> = stack[pos..].to_vec();
                for &node in &cyc {
                    in_cycle[node] = true;
                }
                cycles.push(cyc);
            }
        }
        stack.pop();
        color[u] = 2;
    }

    for i in 0..n {
        if color[i] == 0 {
            dfs(
                i,
                &adj,
                &mut color,
                &mut stack,
                &mut graph.cycles,
                &mut in_cycle,
            );
        }
    }

    for cyc in &graph.cycles {
        let labels: Vec<String> = cyc.iter().map(|i| format!("Q{}", i + 1)).collect();
        graph.warnings.push(format!(
            "Branching cycle detected: {}.",
            labels.join(" -> ")
        ));
    }

    // Compute reachability from unconditional roots.
    let mut reachable = vec![false; n];
    let mut queue: Vec<usize> = Vec::new();
    for i in 0..n {
        if !has_valid_parent[i] && !has_invalid_parent[i] {
            reachable[i] = true;
            queue.push(i);
        }
    }
    while let Some(u) = queue.pop() {
        for &v in &adj[u] {
            if !reachable[v] && !in_cycle[v] {
                reachable[v] = true;
                queue.push(v);
            }
        }
    }

    for i in 0..n {
        if !reachable[i] {
            graph.unreachable.push(i);
            graph
                .warnings
                .push(format!("Q{} is unreachable from root questions.", i + 1));
        }
    }

    graph
}

// ============================================================================
// 4. Two-Way Formula-Safe CSV & Pure-Rust JSON Import/Export
// ============================================================================

/// Tabular response dataset suitable for CSV/JSON/clipboard round-trips.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResponseDataset {
    pub title: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub timestamps: Vec<String>,
}

/// Exports responses as formula-injection-safe CSV.
pub fn export_responses_csv_safe(dataset: &ResponseDataset) -> String {
    let mut header_cells: Vec<String> = dataset
        .headers
        .iter()
        .map(|h| csv_escape_formula_safe(h))
        .collect();
    header_cells.push(csv_escape_formula_safe("Submitted At"));
    let mut out = header_cells.join(",");
    out.push('\n');

    for (ri, row) in dataset.rows.iter().enumerate() {
        let mut cells: Vec<String> = (0..dataset.headers.len())
            .map(|ci| csv_escape_formula_safe(row.get(ci).map(String::as_str).unwrap_or("")))
            .collect();
        let ts = dataset.timestamps.get(ri).map(String::as_str).unwrap_or("");
        cells.push(csv_escape_formula_safe(ts));
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    out
}

/// Imports CSV rows mapped by header name against `expected_headers` (case-insensitive).
pub fn import_responses_csv_mapped(
    csv: &str,
    expected_headers: &[String],
) -> Result<ResponseDataset, String> {
    let parsed = csv_parse(csv);
    let Some(header_row) = parsed.first() else {
        return Err("CSV input is empty.".into());
    };
    let mut col_map: HashMap<String, usize> = HashMap::new();
    for (ci, h) in header_row.iter().enumerate() {
        col_map.insert(h.trim().to_ascii_lowercase(), ci);
    }
    let ts_col = col_map.get("submitted at").copied();

    let mut rows = Vec::with_capacity(parsed.len().saturating_sub(1));
    let mut timestamps = Vec::with_capacity(parsed.len().saturating_sub(1));
    for raw_row in parsed.iter().skip(1) {
        if raw_row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let mapped: Vec<String> = expected_headers
            .iter()
            .map(|eh| {
                col_map
                    .get(&eh.trim().to_ascii_lowercase())
                    .and_then(|&ci| raw_row.get(ci))
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        let ts = ts_col
            .and_then(|ci| raw_row.get(ci))
            .cloned()
            .unwrap_or_default();
        rows.push(mapped);
        timestamps.push(ts);
    }

    Ok(ResponseDataset {
        title: String::new(),
        headers: expected_headers.to_vec(),
        rows,
        timestamps,
    })
}

fn json_escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Serializes a `ResponseDataset` to UTF-8 JSON without external crates.
pub fn export_responses_json(dataset: &ResponseDataset) -> String {
    let mut out = String::new();
    out.push_str("{\n  \"title\": ");
    out.push_str(&json_escape_str(&dataset.title));
    out.push_str(",\n  \"headers\": [");
    for (i, h) in dataset.headers.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&json_escape_str(h));
    }
    out.push_str("],\n  \"rows\": [");
    for (ri, row) in dataset.rows.iter().enumerate() {
        if ri > 0 {
            out.push(',');
        }
        out.push_str("\n    [");
        for (ci, cell) in row.iter().enumerate() {
            if ci > 0 {
                out.push_str(", ");
            }
            out.push_str(&json_escape_str(cell));
        }
        out.push(']');
    }
    out.push_str("\n  ],\n  \"timestamps\": [");
    for (i, ts) in dataset.timestamps.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&json_escape_str(ts));
    }
    out.push_str("]\n}\n");
    out
}

struct MiniJsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MiniJsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, expected: u8) -> Result<(), String> {
        self.skip_ws();
        match self.bytes.get(self.pos).copied() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            Some(b) => Err(format!(
                "JSON parse error: expected '{}' got '{}'",
                expected as char, b as char
            )),
            None => Err(format!(
                "JSON parse error: unexpected EOF expecting '{}'",
                expected as char
            )),
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "JSON parse error: dangling escape".to_string())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'u' => {
                        let hex = self
                            .bytes
                            .get(self.pos..self.pos + 4)
                            .ok_or_else(|| "JSON parse error: truncated \\u escape".to_string())?;
                        let hex_str = std::str::from_utf8(hex)
                            .map_err(|_| "JSON parse error: invalid \\u escape".to_string())?;
                        let code = u32::from_str_radix(hex_str, 16)
                            .map_err(|_| "JSON parse error: bad hex in \\u escape".to_string())?;
                        self.pos += 4;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        } else {
                            out.push('\u{FFFD}');
                        }
                    }
                    other => {
                        return Err(format!(
                            "JSON parse error: unknown escape '\\{}'",
                            other as char
                        ));
                    }
                }
            } else {
                let s = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "JSON parse error: invalid UTF-8".to_string())?;
                let ch = s.chars().next().unwrap();
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("JSON parse error: unterminated string".into())
    }

    fn parse_string_array(&mut self) -> Result<Vec<String>, String> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(items);
        }
        loop {
            items.push(self.parse_string()?);
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(items);
                }
                _ => return Err("JSON parse error: expected ',' or ']' in array".into()),
            }
        }
    }

    fn parse_matrix(&mut self) -> Result<Vec<Vec<String>>, String> {
        self.expect(b'[')?;
        let mut rows = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(rows);
        }
        loop {
            rows.push(self.parse_string_array()?);
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(rows);
                }
                _ => return Err("JSON parse error: expected ',' or ']' in rows".into()),
            }
        }
    }

    fn parse_dataset(&mut self) -> Result<ResponseDataset, String> {
        let mut ds = ResponseDataset::default();
        self.expect(b'{')?;
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(ds);
        }
        loop {
            let key = self.parse_string()?;
            self.expect(b':')?;
            match key.as_str() {
                "title" => ds.title = self.parse_string()?,
                "headers" => ds.headers = self.parse_string_array()?,
                "rows" => ds.rows = self.parse_matrix()?,
                "timestamps" => ds.timestamps = self.parse_string_array()?,
                _ => {
                    return Err(format!("JSON parse error: unexpected key '{key}'"));
                }
            }
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(ds);
                }
                _ => return Err("JSON parse error: expected ',' or '}' in object".into()),
            }
        }
    }
}

/// Parses a `ResponseDataset` previously produced by `export_responses_json`.
pub fn import_responses_json(json: &str) -> Result<ResponseDataset, String> {
    let mut parser = MiniJsonParser::new(json);
    let ds = parser.parse_dataset()?;
    parser.skip_ws();
    if parser.pos < parser.bytes.len() {
        return Err("JSON parse error: trailing unexpected tokens".into());
    }
    Ok(ds)
}

// ============================================================================
// 5. Standalone Offline HTML5 Form Export (Zero External Deps, XSS Escaped)
// ============================================================================

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

/// Exports a self-contained offline HTML5 form with inline CSS and minimal JS
/// that downloads submitted responses as JSON locally. Contains zero external URLs.
pub fn export_standalone_html_form(form: &FormProject) -> String {
    let safe_title = escape_html(&form.title);
    let mut fields_html = String::new();
    for (i, q) in form.questions.iter().enumerate() {
        let prompt = escape_html(&q.prompt);
        let req_attr = if q.required { " required" } else { "" };
        let req_mark = if q.required { " *" } else { "" };
        let field_name = format!("q{i}");
        fields_html.push_str(&format!(
            "<div class=\"field\"><label for=\"{field_name}\">{}. {prompt}{req_mark}</label>",
            i + 1
        ));
        match q.kind {
            super::QKind::Paragraph => {
                fields_html.push_str(&format!(
                    "<textarea id=\"{field_name}\" name=\"{field_name}\" rows=\"3\"{req_attr}></textarea>"
                ));
            }
            super::QKind::Number | super::QKind::Rating1to5 => {
                let min_a = q
                    .min_value
                    .map(|v| format!(" min=\"{v}\""))
                    .unwrap_or_else(|| {
                        if matches!(q.kind, super::QKind::Rating1to5) {
                            " min=\"1\" max=\"5\"".into()
                        } else {
                            String::new()
                        }
                    });
                let max_a = q
                    .max_value
                    .map(|v| format!(" max=\"{v}\""))
                    .unwrap_or_default();
                fields_html.push_str(&format!(
                    "<input type=\"number\" id=\"{field_name}\" name=\"{field_name}\"{min_a}{max_a}{req_attr}>"
                ));
            }
            super::QKind::Email => {
                fields_html.push_str(&format!(
                    "<input type=\"email\" id=\"{field_name}\" name=\"{field_name}\"{req_attr}>"
                ));
            }
            super::QKind::Date => {
                fields_html.push_str(&format!(
                    "<input type=\"date\" id=\"{field_name}\" name=\"{field_name}\"{req_attr}>"
                ));
            }
            super::QKind::MultipleChoice | super::QKind::YesNo => {
                fields_html.push_str(&format!(
                    "<select id=\"{field_name}\" name=\"{field_name}\"{req_attr}><option value=\"\">-- Select --</option>"
                ));
                for opt in &q.options {
                    let safe_opt = escape_html(opt);
                    fields_html
                        .push_str(&format!("<option value=\"{safe_opt}\">{safe_opt}</option>"));
                }
                fields_html.push_str("</select>");
            }
            super::QKind::ShortText => {
                fields_html.push_str(&format!(
                    "<input type=\"text\" id=\"{field_name}\" name=\"{field_name}\"{req_attr}>"
                ));
            }
        }
        fields_html.push_str("</div>\n");
    }

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{safe_title}</title>
<style>
body{{font-family:system-ui,sans-serif;max-width:680px;margin:2rem auto;padding:0 1rem;background:#f8fafc;color:#0f172a}}
h1{{font-size:1.5rem;margin-bottom:1rem}}
.card{{background:#fff;border:1px solid #e2e8f0;border-radius:8px;padding:1.5rem}}
.field{{margin-bottom:1rem}}
label{{display:block;font-weight:600;margin-bottom:.35rem}}
input,textarea,select{{width:100%;box-sizing:border-box;padding:.5rem;border:1px solid #cbd5e1;border-radius:6px;font:inherit}}
button{{background:#a16207;color:#fff;border:0;border-radius:6px;padding:.6rem 1.2rem;font-weight:600;cursor:pointer}}
</style>
</head>
<body>
<div class="card">
<h1>{safe_title}</h1>
<form id="vf-form">
{fields_html}<button type="submit">Save Response (JSON)</button>
</form>
</div>
<script>
document.getElementById('vf-form').addEventListener('submit', function(e) {{
  e.preventDefault();
  var fd = new FormData(e.target);
  var obj = {{ submitted_at: new Date().toISOString(), answers: {{}} }};
  fd.forEach(function(v, k) {{ obj.answers[k] = String(v); }});
  var blob = new Blob([JSON.stringify(obj, null, 2)], {{ type: 'application/json' }});
  var a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = 'response.json';
  a.click();
  URL.revokeObjectURL(a.href);
}});
</script>
</body>
</html>
"#
    )
}

// ============================================================================
// 6. PDF Summary Report Export via `vellum-pdf`
// ============================================================================

/// Generates a multi-page PDF 1.4 summary report using `vellum-pdf`, including
/// title, completion statistics, and per-question distribution bar charts.
pub fn export_summary_pdf_via_vellum_pdf(form: &FormProject) -> Result<Vec<u8>, String> {
    let mut doc = PdfDocument::new(&form.title);
    doc.set_creator("Vellum Form");
    doc.set_subject("Offline Form Summary Report");

    let page_w = 612.0;
    let page_h = 792.0;
    let mut page = PdfPage::new(page_w, page_h);
    let mut y_top = 48.0f32;

    page.draw_text(
        &form.title,
        48.0,
        y_top,
        PdfFont::HelveticaBold,
        18.0,
        ColorRgba::rgb(15, 23, 42),
    );
    y_top += 26.0;
    let meta = format!(
        "{} questions  |  {} responses",
        form.questions.len(),
        form.responses.len()
    );
    page.draw_text(
        &meta,
        48.0,
        y_top,
        PdfFont::Helvetica,
        10.0,
        ColorRgba::rgb(71, 85, 105),
    );
    y_top += 28.0;

    let accent = ColorRgba::rgb(161, 98, 7);
    for (qi, q) in form.questions.iter().enumerate() {
        let stats = form.compute_question_stats(qi);
        let chart_h = 128.0;
        let block_h = 40.0 + chart_h + 18.0;
        if y_top + block_h > page_h - 48.0 {
            doc.add_page(page);
            page = PdfPage::new(page_w, page_h);
            y_top = 48.0;
        }
        let heading = format!("Q{}. {} [{}]", qi + 1, q.prompt, q.kind.label());
        page.draw_text(
            &heading,
            48.0,
            y_top,
            PdfFont::HelveticaBold,
            11.0,
            ColorRgba::rgb(15, 23, 42),
        );
        y_top += 16.0;

        let mut stat_line = format!(
            "Completion: {:.0}% ({}/{})",
            stats.completion_pct, stats.answered, stats.total
        );
        if let (Some(mn), Some(mx), Some(av)) =
            (stats.numeric_min, stats.numeric_max, stats.numeric_avg)
        {
            stat_line.push_str(&format!("  |  Min: {mn:.2}  Max: {mx:.2}  Avg: {av:.2}"));
        }
        page.draw_text(
            &stat_line,
            48.0,
            y_top,
            PdfFont::Helvetica,
            9.0,
            ColorRgba::rgb(71, 85, 105),
        );
        y_top += 16.0;

        let mut series: Vec<(String, f64)> = stats
            .counts
            .iter()
            .take(8)
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        if series.is_empty() {
            series.push(("No answers".into(), 0.0));
        }
        let spec = ChartSpec {
            title: format!("Q{} Distribution", qi + 1),
            kind: ChartKind::HorizontalBar,
            series,
            accent,
        };
        page.draw_chart(&spec, 48.0, y_top, 516.0, chart_h);
        y_top += chart_h + 18.0;
    }

    doc.add_page(page);
    let total_pages = doc.pages.len();
    for (idx, p) in doc.pages.iter_mut().enumerate() {
        p.draw_header_footer(
            &form.title,
            "Vellum Form Offline Report",
            idx + 1,
            total_pages,
        );
    }
    doc.to_bytes().map_err(|e| e.to_string())
}

// ============================================================================
// 7. Large-Response-Set Virtualization Helper
// ============================================================================

/// Computes the visible row index range for a virtualized response table.
pub fn visible_response_range(
    total_rows: usize,
    scroll_offset_px: f32,
    viewport_height_px: f32,
    row_height_px: f32,
    overscan: usize,
) -> Range<usize> {
    if total_rows == 0 || !row_height_px.is_finite() || row_height_px <= 0.0 {
        return 0..0;
    }
    let scroll = if scroll_offset_px.is_finite() && scroll_offset_px > 0.0 {
        scroll_offset_px
    } else {
        0.0
    };
    let vh = if viewport_height_px.is_finite() && viewport_height_px > 0.0 {
        viewport_height_px
    } else {
        0.0
    };
    let first = (scroll / row_height_px).floor() as usize;
    let visible_count = (vh / row_height_px).ceil() as usize;
    let start = first.saturating_sub(overscan).min(total_rows);
    let end = first
        .saturating_add(visible_count)
        .saturating_add(overscan)
        .min(total_rows);
    start..end
}

/// Aggregates counts across large response slices for a single column index.
pub fn aggregate_column_counts(rows: &[Vec<String>], col_idx: usize) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for row in rows {
        if let Some(val) = row.get(col_idx) {
            let t = val.trim();
            if !t.is_empty() {
                *counts.entry(t.to_string()).or_insert(0) += 1;
            }
        }
    }
    counts
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{QKind, Question};

    #[test]
    fn extended_field_multiselect_validation() {
        let kind = ExtendedFieldKind::MultiSelect {
            options: vec!["Rust".into(), "Go".into(), "Zig".into()],
            min_select: Some(1),
            max_select: Some(2),
        };
        assert!(validate_extended_field(&kind, "Rust; Zig", true).is_ok());
        assert!(validate_extended_field(&kind, "Rust; Go; Zig", true).is_err());
        assert!(validate_extended_field(&kind, "Python", true).is_err());
        assert!(validate_extended_field(&kind, "", true).is_err());
        assert!(validate_extended_field(&kind, "", false).is_ok());
    }

    #[test]
    fn extended_field_likert_matrix_validation() {
        let kind = ExtendedFieldKind::LikertMatrix {
            rows: vec!["Speed".into(), "Design".into()],
            columns: vec!["Low".into(), "Med".into(), "High".into()],
        };
        assert!(validate_extended_field(&kind, "Speed=High; Design=Med", true).is_ok());
        assert!(validate_extended_field(&kind, "Speed=High", true).is_err());
        assert!(validate_extended_field(&kind, "Speed=High", false).is_ok());
        assert!(validate_extended_field(&kind, "Speed=Invalid", true).is_err());
        assert!(validate_extended_field(&kind, "Malformed", true).is_err());
    }

    #[test]
    fn extended_field_dropdown_and_fileref_validation() {
        let dd_strict = ExtendedFieldKind::Dropdown {
            options: vec!["A".into(), "B".into()],
            allow_other: false,
        };
        assert!(validate_extended_field(&dd_strict, "A", true).is_ok());
        assert!(validate_extended_field(&dd_strict, "Custom", true).is_err());

        let dd_other = ExtendedFieldKind::Dropdown {
            options: vec!["A".into(), "B".into()],
            allow_other: true,
        };
        assert!(validate_extended_field(&dd_other, "Custom", true).is_ok());

        let file_kind = ExtendedFieldKind::FileRef {
            allowed_extensions: vec!["pdf".into(), ".png".into()],
            max_size_bytes: Some(1024),
        };
        assert!(validate_extended_field(&file_kind, "docs/report.pdf|512", true).is_ok());
        assert!(validate_extended_field(&file_kind, "../secret.pdf|10", true).is_err());
        assert!(validate_extended_field(&file_kind, "script.exe|10", true).is_err());
        assert!(validate_extended_field(&file_kind, "big.png|2048", true).is_err());
    }

    #[test]
    fn pattern_validator_email_phone_postal() {
        let email_pat = r"^[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}$";
        assert!(validate_pattern("asha@example.com", email_pat).unwrap());
        assert!(!validate_pattern("bad-email@", email_pat).unwrap());

        let phone_pat = r"^\+?[0-9]{1,3}-[0-9]{3}-[0-9]{4}$";
        assert!(validate_pattern("+1-555-0199", phone_pat).unwrap());
        assert!(!validate_pattern("5550199", phone_pat).unwrap());

        let postal_pat = r"^\d{5}(-\d{4})?$";
        assert!(validate_pattern("94107", postal_pat).unwrap());
        assert!(validate_pattern("94107-1234", postal_pat).unwrap());
        assert!(!validate_pattern("9410", postal_pat).unwrap());
    }

    #[test]
    fn pattern_validator_anchors_classes_quantifiers_and_alternation() {
        assert!(validate_pattern("cat", r"^(cat|dog)$").unwrap());
        assert!(validate_pattern("dog", r"^(cat|dog)$").unwrap());
        assert!(!validate_pattern("bird", r"^(cat|dog)$").unwrap());
        assert!(validate_pattern("foo 123 bar", r"\s\d+\s").unwrap());
        assert!(validate_pattern("ab", r"^[^0-9]{2}$").unwrap());
        assert!(!validate_pattern("a9", r"^[^0-9]{2}$").unwrap());
        assert!(validate_pattern("a.b", r"^a\.b$").unwrap());
        assert!(!validate_pattern("axb", r"^a\.b$").unwrap());
    }

    #[test]
    fn pattern_validator_syntax_errors_and_redos_guard() {
        assert!(validate_pattern("abc", r"[unclosed").is_err());
        assert!(validate_pattern("abc", r"(unclosed").is_err());
        assert!(validate_pattern("abc", r"a{5,2}").is_err());
        assert!(validate_pattern("abc", r"trailing\").is_err());
        assert!(validate_pattern("abc", r"*invalid").is_err());

        // Classic ReDoS pattern must not hang; either returns Err or completes swiftly.
        let evil = "a".repeat(30) + "!";
        let res = validate_pattern(&evil, r"^(a+)+$");
        assert!(res.is_err() || res == Ok(false));
    }

    #[test]
    fn branching_graph_builds_edges_and_detects_no_warnings_on_valid_form() {
        let form = FormProject::template_customer_feedback();
        let graph = build_branching_graph(&form);
        assert_eq!(graph.node_count, 5);
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.edges[0].from_question, 3);
        assert_eq!(graph.edges[0].to_question, 4);
        assert!(graph.cycles.is_empty());
        assert!(graph.unreachable.is_empty());
        assert!(graph.warnings.is_empty());
    }

    #[test]
    fn branching_graph_detects_cycles_and_unreachable_questions() {
        let mut q0 = Question::simple("A", QKind::ShortText, false, vec![]);
        let mut q1 = Question::simple("B", QKind::ShortText, false, vec![]);
        let mut q2 = Question::simple("C", QKind::ShortText, false, vec![]);
        q0.show_if_question = Some(1);
        q0.show_if_equals = "yes".into();
        q1.show_if_question = Some(0);
        q1.show_if_equals = "yes".into();
        q2.show_if_question = Some(99);
        q2.show_if_equals = "yes".into();

        let form = FormProject {
            title: "Cyclic".into(),
            questions: vec![q0, q1, q2],
            responses: vec![],
            response_timestamps: vec![],
        };
        let graph = build_branching_graph(&form);
        assert!(!graph.cycles.is_empty());
        assert!(graph.unreachable.contains(&0));
        assert!(graph.unreachable.contains(&1));
        assert!(graph.unreachable.contains(&2));
        assert!(!graph.warnings.is_empty());
    }

    #[test]
    fn csv_two_way_roundtrip_mapped_headers_and_formula_safety() {
        let ds = ResponseDataset {
            title: "Survey".into(),
            headers: vec!["Name".into(), "Comment".into()],
            rows: vec![
                vec!["Asha".into(), "Great, fast!".into()],
                vec!["=SUM(A1:A2)".into(), "@cmd".into()],
            ],
            timestamps: vec!["2026-12-30 10:00:00".into(), "2026-12-31 11:00:00".into()],
        };
        let csv = export_responses_csv_safe(&ds);
        assert!(csv.contains("'=SUM(A1:A2)"));
        assert!(csv.contains("'@cmd"));

        // Reordered expected headers still map correctly.
        let imported =
            import_responses_csv_mapped(&csv, &["Comment".into(), "Name".into()]).unwrap();
        assert_eq!(imported.rows.len(), 2);
        assert_eq!(imported.rows[0][0], "Great, fast!");
        assert_eq!(imported.rows[0][1], "Asha");
        assert_eq!(imported.timestamps[1], "2026-12-31 11:00:00");
    }

    #[test]
    fn json_two_way_roundtrip_with_unicode_and_escapes() {
        let ds = ResponseDataset {
            title: "Cafe \"Survey\"".into(),
            headers: vec!["Name".into(), "Note".into()],
            rows: vec![vec!["José".into(), "Line1\nLine2\t\"quoted\"".into()]],
            timestamps: vec!["2026-12-31 09:00:00".into()],
        };
        let json = export_responses_json(&ds);
        let back = import_responses_json(&json).expect("JSON round-trip should succeed");
        assert_eq!(back, ds);
    }

    #[test]
    fn standalone_html_export_is_offline_and_xss_escaped() {
        let form = FormProject {
            title: "<script>alert(1)</script> Feedback".into(),
            questions: vec![Question::simple(
                "Name <img src=x onerror=alert(2)>",
                QKind::ShortText,
                true,
                vec![],
            )],
            responses: vec![],
            response_timestamps: vec![],
        };
        let html = export_standalone_html_form(&form);
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(!html.contains("<img src=x onerror=alert(2)>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    }

    #[test]
    fn pdf_summary_report_via_vellum_pdf_produces_valid_pdf_14() {
        let form = FormProject::sample();
        let pdf = export_summary_pdf_via_vellum_pdf(&form).expect("vellum-pdf export should work");
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Creator (Vellum Form)"));
        assert!(text.contains("How fast does Vellum feel?"));
    }

    #[test]
    fn large_response_set_5000_virtualization_and_aggregation_stress() {
        let choices = ["Write", "Grid", "Deck", "Base", "Mail"];
        let mut rows = Vec::with_capacity(5000);
        for i in 0..5000 {
            rows.push(vec![
                format!("User {i}"),
                format!("{}", (i % 5) + 1),
                choices[i % choices.len()].into(),
            ]);
        }

        let range = visible_response_range(rows.len(), 2400.0, 480.0, 24.0, 5);
        assert_eq!(range, 95..125);
        assert_eq!(visible_response_range(0, 0.0, 480.0, 24.0, 5), 0..0);
        assert_eq!(visible_response_range(10, -50.0, 480.0, 24.0, 5), 0..10);

        let counts = aggregate_column_counts(&rows, 2);
        assert_eq!(counts.len(), 5);
        assert_eq!(counts.get("Grid"), Some(&1000));
        assert_eq!(counts.get("Mail"), Some(&1000));
    }
}
