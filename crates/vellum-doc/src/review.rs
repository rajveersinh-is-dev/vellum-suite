//! Review, collaboration, navigation, and search utilities for `Document`:
//! - Word-level LCS diff engine and tracked revision helpers
//! - Threaded comments with optional text ranges
//! - Named bookmarks and cross-reference resolution
//! - Regex-free search/replace (case-sensitive, whole-word, wildcard `*`/`?`)

use serde::{Deserialize, Serialize};

use crate::{Bookmark, Comment, DocBlock, Document, Revision, RevisionKind};

/// A reply attached to a document [`Comment`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentReply {
    pub id: u64,
    pub author: String,
    pub text: String,
}

/// A single segment returned by [`diff_blocks_lcs`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffSegment {
    Equal(String),
    Insert(String),
    Delete(String),
}

/// Resolved destination metadata for a named bookmark cross-reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossRef {
    pub name: String,
    pub block_index: usize,
    pub heading_text: Option<String>,
    pub estimated_page: usize,
}

/// Options for regex-free document search and replace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// Enables glob/wildcard matching: `*` (0+ chars), `?` (1 char), `\` escape.
    pub wildcard: bool,
}

/// A single match located inside a paragraph block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub block_index: usize,
    /// Byte start offset within `paragraph.effective_text()`.
    pub start: usize,
    /// Byte end offset (exclusive) within `paragraph.effective_text()`.
    pub end: usize,
    pub matched_text: String,
}

/// Splits text into alternating word/punctuation tokens and whitespace runs so
/// concatenating tokens reproduces the original string byte-for-byte.
fn split_diff_tokens(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = 0usize;
    let mut chars = text.char_indices();
    let mut prev_ws: Option<bool> = None;

    while let Some((idx, ch)) = chars.next() {
        let is_ws = ch.is_whitespace();
        match prev_ws {
            None => {
                start = idx;
                prev_ws = Some(is_ws);
            }
            Some(p) if p == is_ws => {}
            Some(_) => {
                tokens.push(&text[start..idx]);
                start = idx;
                prev_ws = Some(is_ws);
            }
        }
    }
    if prev_ws.is_some() && start < text.len() {
        tokens.push(&text[start..]);
    }
    tokens
}

fn push_segment(out: &mut Vec<DiffSegment>, seg: DiffSegment) {
    match (&seg, out.last_mut()) {
        (DiffSegment::Equal(s), _) | (DiffSegment::Insert(s), _) | (DiffSegment::Delete(s), _)
            if s.is_empty() => {}
        (DiffSegment::Equal(s), Some(DiffSegment::Equal(prev))) => prev.push_str(s),
        (DiffSegment::Insert(s), Some(DiffSegment::Insert(prev))) => prev.push_str(s),
        (DiffSegment::Delete(s), Some(DiffSegment::Delete(prev))) => prev.push_str(s),
        _ => out.push(seg),
    }
}

/// Computes a word- and whitespace-preserving LCS diff between `old` and `new`.
///
/// Invariants:
/// - Concatenating all `Equal` + `Delete` segments reconstructs `old` exactly.
/// - Concatenating all `Equal` + `Insert` segments reconstructs `new` exactly.
/// - Adjacent segments of the same variant are coalesced.
pub fn diff_blocks_lcs(old: &str, new: &str) -> Vec<DiffSegment> {
    if old == new {
        if old.is_empty() {
            return Vec::new();
        }
        return vec![DiffSegment::Equal(old.to_string())];
    }
    if old.is_empty() {
        return vec![DiffSegment::Insert(new.to_string())];
    }
    if new.is_empty() {
        return vec![DiffSegment::Delete(old.to_string())];
    }

    let old_toks = split_diff_tokens(old);
    let new_toks = split_diff_tokens(new);

    // Trim identical prefix and suffix tokens to keep the DP table compact.
    let mut prefix = 0usize;
    let min_len = old_toks.len().min(new_toks.len());
    while prefix < min_len && old_toks[prefix] == new_toks[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    let rem_old = old_toks.len() - prefix;
    let rem_new = new_toks.len() - prefix;
    let max_suffix = rem_old.min(rem_new);
    while suffix < max_suffix
        && old_toks[old_toks.len() - 1 - suffix] == new_toks[new_toks.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mid_old = &old_toks[prefix..old_toks.len() - suffix];
    let mid_new = &new_toks[prefix..new_toks.len() - suffix];

    let mut out = Vec::new();
    if prefix > 0 {
        let mut s = String::new();
        for t in &old_toks[..prefix] {
            s.push_str(t);
        }
        push_segment(&mut out, DiffSegment::Equal(s));
    }

    let n = mid_old.len();
    let m = mid_new.len();
    const MAX_DP_CELLS: usize = 250_000;

    if n == 0 && m > 0 {
        let mut s = String::new();
        for t in mid_new {
            s.push_str(t);
        }
        push_segment(&mut out, DiffSegment::Insert(s));
    } else if m == 0 && n > 0 {
        let mut s = String::new();
        for t in mid_old {
            s.push_str(t);
        }
        push_segment(&mut out, DiffSegment::Delete(s));
    } else if n.saturating_mul(m) > MAX_DP_CELLS {
        // Fallback for extremely large differing cores to bound memory/time.
        let mut del_s = String::new();
        for t in mid_old {
            del_s.push_str(t);
        }
        let mut ins_s = String::new();
        for t in mid_new {
            ins_s.push_str(t);
        }
        push_segment(&mut out, DiffSegment::Delete(del_s));
        push_segment(&mut out, DiffSegment::Insert(ins_s));
    } else {
        let cols = m + 1;
        let mut dp = vec![0u32; (n + 1) * cols];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i * cols + j] = if mid_old[i] == mid_new[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }

        let mut i = 0usize;
        let mut j = 0usize;
        while i < n && j < m {
            if mid_old[i] == mid_new[j] {
                push_segment(&mut out, DiffSegment::Equal(mid_old[i].to_string()));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                push_segment(&mut out, DiffSegment::Delete(mid_old[i].to_string()));
                i += 1;
            } else {
                push_segment(&mut out, DiffSegment::Insert(mid_new[j].to_string()));
                j += 1;
            }
        }
        while i < n {
            push_segment(&mut out, DiffSegment::Delete(mid_old[i].to_string()));
            i += 1;
        }
        while j < m {
            push_segment(&mut out, DiffSegment::Insert(mid_new[j].to_string()));
            j += 1;
        }
    }

    if suffix > 0 {
        let mut s = String::new();
        for t in &old_toks[old_toks.len() - suffix..] {
            s.push_str(t);
        }
        push_segment(&mut out, DiffSegment::Equal(s));
    }

    out
}

impl Document {
    /// Converts the LCS diff between `old` and `new` into tracked [`Revision`]
    /// entries anchored at `block_index`. Returns the IDs of created revisions.
    pub fn apply_diff_revisions(&mut self, block_index: usize, old: &str, new: &str) -> Vec<u64> {
        let segments = diff_blocks_lcs(old, new);
        let mut created_ids = Vec::new();
        let mut i = 0usize;
        while i < segments.len() {
            match (&segments[i], segments.get(i + 1)) {
                (DiffSegment::Delete(del_text), Some(DiffSegment::Insert(ins_text))) => {
                    let id = vellum_core::next_id();
                    self.revisions.push(Revision {
                        id,
                        block_index,
                        kind: RevisionKind::Replace,
                        author: self.author.clone(),
                        old_text: del_text.clone(),
                        new_text: ins_text.clone(),
                        accepted: None,
                    });
                    created_ids.push(id);
                    i += 2;
                }
                (DiffSegment::Insert(ins_text), Some(DiffSegment::Delete(del_text))) => {
                    let id = vellum_core::next_id();
                    self.revisions.push(Revision {
                        id,
                        block_index,
                        kind: RevisionKind::Replace,
                        author: self.author.clone(),
                        old_text: del_text.clone(),
                        new_text: ins_text.clone(),
                        accepted: None,
                    });
                    created_ids.push(id);
                    i += 2;
                }
                (DiffSegment::Insert(ins_text), _) => {
                    let id = vellum_core::next_id();
                    self.revisions.push(Revision {
                        id,
                        block_index,
                        kind: RevisionKind::Insert,
                        author: self.author.clone(),
                        old_text: String::new(),
                        new_text: ins_text.clone(),
                        accepted: None,
                    });
                    created_ids.push(id);
                    i += 1;
                }
                (DiffSegment::Delete(del_text), _) => {
                    let id = vellum_core::next_id();
                    self.revisions.push(Revision {
                        id,
                        block_index,
                        kind: RevisionKind::Delete,
                        author: self.author.clone(),
                        old_text: del_text.clone(),
                        new_text: String::new(),
                        accepted: None,
                    });
                    created_ids.push(id);
                    i += 1;
                }
                (DiffSegment::Equal(_), _) => {
                    i += 1;
                }
            }
        }
        created_ids
    }

    /// Accepts all pending revisions (`accepted.is_none()`).
    /// Returns the number of revisions newly accepted.
    pub fn accept_all_revisions(&mut self) -> usize {
        let mut count = 0usize;
        for rev in &mut self.revisions {
            if rev.accepted.is_none() {
                rev.accepted = Some(true);
                count += 1;
            }
        }
        count
    }

    /// Safely rejects pending revisions in reverse order using
    /// [`Document::reject_revision_safe`].
    /// Returns the number of revisions cleanly rejected and reverted.
    pub fn reject_all_revisions(&mut self) -> usize {
        let pending_ids: Vec<u64> = self
            .revisions
            .iter()
            .rev()
            .filter(|r| r.accepted.is_none())
            .map(|r| r.id)
            .collect();
        let mut count = 0usize;
        for id in pending_ids {
            if self.reject_revision_safe(id) {
                count += 1;
            }
        }
        count
    }

    /// Adds a comment anchored to `block_index` with an optional `(start, end)`
    /// byte range inside the block's text. Returns the new comment ID.
    pub fn add_comment_with_range(
        &mut self,
        block_index: usize,
        range: Option<(usize, usize)>,
        text: impl Into<String>,
    ) -> u64 {
        let id = vellum_core::next_id();
        self.comments.push(Comment {
            id,
            block_index,
            author: self.author.clone(),
            text: text.into(),
            resolved: false,
            range,
            replies: Vec::new(),
        });
        id
    }

    /// Appends a reply to an existing comment. Returns the new reply ID if found.
    pub fn reply_to_comment(
        &mut self,
        comment_id: u64,
        author: impl Into<String>,
        text: impl Into<String>,
    ) -> Option<u64> {
        let comment = self.comments.iter_mut().find(|c| c.id == comment_id)?;
        let reply_id = vellum_core::next_id();
        comment.replies.push(CommentReply {
            id: reply_id,
            author: author.into(),
            text: text.into(),
        });
        Some(reply_id)
    }

    /// Sets the `resolved` flag on a comment. Returns `true` if the comment existed.
    pub fn resolve_comment(&mut self, comment_id: u64, resolved: bool) -> bool {
        if let Some(comment) = self.comments.iter_mut().find(|c| c.id == comment_id) {
            comment.resolved = resolved;
            true
        } else {
            false
        }
    }

    /// Removes a comment by ID. Returns `true` if removed.
    pub fn delete_comment(&mut self, comment_id: u64) -> bool {
        let before = self.comments.len();
        self.comments.retain(|c| c.id != comment_id);
        self.comments.len() < before
    }

    /// Returns all comments anchored to `block_index`.
    pub fn comments_for_block(&self, block_index: usize) -> Vec<&Comment> {
        self.comments
            .iter()
            .filter(|c| c.block_index == block_index)
            .collect()
    }

    /// Returns all unresolved comments across the document.
    pub fn unresolved_comments(&self) -> Vec<&Comment> {
        self.comments.iter().filter(|c| !c.resolved).collect()
    }

    /// Adds or updates a named bookmark anchored to `block_index`.
    /// Returns `false` if `name` is empty or `block_index` is out of bounds.
    pub fn add_bookmark(&mut self, name: impl Into<String>, block_index: usize) -> bool {
        let name = name.into().trim().to_string();
        if name.is_empty() || block_index >= self.blocks.len() {
            return false;
        }
        if let Some(existing) = self.bookmarks.iter_mut().find(|b| b.name == name) {
            existing.block_index = block_index;
        } else {
            self.bookmarks.push(Bookmark { name, block_index });
        }
        true
    }

    /// Removes a named bookmark. Returns `true` if present and removed.
    pub fn remove_bookmark(&mut self, name: &str) -> bool {
        let before = self.bookmarks.len();
        self.bookmarks.retain(|b| b.name != name);
        self.bookmarks.len() < before
    }

    /// Looks up a bookmark by exact name.
    pub fn get_bookmark(&self, name: &str) -> Option<&Bookmark> {
        self.bookmarks.iter().find(|b| b.name == name)
    }

    /// Resolves a named bookmark into a [`CrossRef`] containing its block index,
    /// heading text (the block's own heading text, or the nearest preceding heading),
    /// and estimated page number.
    pub fn resolve_cross_ref(&self, name: &str) -> Option<CrossRef> {
        let bm = self.get_bookmark(name)?;
        if bm.block_index >= self.blocks.len() {
            return None;
        }
        let target_idx = bm.block_index;
        let mut words_seen = 0usize;
        let mut extra_pts = 0.0f32;
        let mut page = 1usize;
        let mut h = self.page_size.dimensions_pt().1;
        if self.orientation == vellum_core::PageOrientation::Landscape {
            h = self.page_size.dimensions_pt().0;
        }
        let usable_h = (h - self.margins.top_pt - self.margins.bottom_pt - 24.0).max(200.0);

        let mut heading_text: Option<String> = None;
        let mut estimated_page = 1usize;

        for (idx, block) in self.blocks.iter().enumerate() {
            let est_offset = (words_seen / 350) + (extra_pts / usable_h) as usize;
            if let DocBlock::Paragraph(p) = block
                && p.style.heading_level().is_some()
            {
                heading_text = Some(p.effective_text());
            }
            if idx == target_idx {
                estimated_page = page + est_offset;
                break;
            }
            match block {
                DocBlock::PageBreak => {
                    page += 1;
                    words_seen = 0;
                    extra_pts = 0.0;
                }
                DocBlock::Paragraph(p) => {
                    words_seen += p.effective_text().split_whitespace().count();
                }
                DocBlock::Table(t) => {
                    extra_pts += t.rows.len() as f32 * 19.5 + 10.0;
                }
                DocBlock::Image(img) => {
                    extra_pts += img.height_pt.min(180.0) + 12.0;
                }
                DocBlock::Chart(_) => {
                    extra_pts += 174.0;
                }
            }
        }

        Some(CrossRef {
            name: bm.name.clone(),
            block_index: target_idx,
            heading_text,
            estimated_page,
        })
    }

    /// Finds all matches across paragraph blocks using [`SearchOptions`].
    pub fn find_with_options(&self, query: &str, opts: &SearchOptions) -> Vec<SearchMatch> {
        if query.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for (bi, block) in self.blocks.iter().enumerate() {
            if let DocBlock::Paragraph(p) = block {
                let text = p.effective_text();
                for (s, e) in find_matches_with_options(&text, query, opts) {
                    hits.push(SearchMatch {
                        block_index: bi,
                        start: s,
                        end: e,
                        matched_text: text[s..e].to_string(),
                    });
                }
            }
        }
        hits
    }

    /// Replaces all matches across paragraph blocks using [`SearchOptions`],
    /// preserving inline spans whenever matches do not cross span boundaries.
    /// Returns the total number of replacements made.
    pub fn replace_all_with_options(
        &mut self,
        query: &str,
        replacement: &str,
        opts: &SearchOptions,
    ) -> usize {
        if query.is_empty() {
            return 0;
        }
        let mut total = 0usize;
        for block in &mut self.blocks {
            if let DocBlock::Paragraph(p) = block {
                if !p.spans.is_empty() {
                    let full = p.effective_text();
                    let matches = find_matches_with_options(&full, query, opts);
                    if matches.is_empty() {
                        continue;
                    }
                    let mut span_ranges = Vec::with_capacity(p.spans.len());
                    let mut cursor = 0usize;
                    for sp in &p.spans {
                        let next = cursor + sp.text.len();
                        span_ranges.push((cursor, next));
                        cursor = next;
                    }
                    let crosses_boundary = matches
                        .iter()
                        .any(|&(ms, me)| !span_ranges.iter().any(|&(ss, se)| ms >= ss && me <= se));
                    if crosses_boundary {
                        p.set_text(crate::replace_matches(&full, &matches, replacement));
                        total += matches.len();
                    } else {
                        for sp in &mut p.spans {
                            let sp_matches = find_matches_with_options(&sp.text, query, opts);
                            if !sp_matches.is_empty() {
                                sp.text =
                                    crate::replace_matches(&sp.text, &sp_matches, replacement);
                                total += sp_matches.len();
                            }
                        }
                        p.sync_text_from_spans();
                    }
                } else {
                    let matches = find_matches_with_options(&p.text, query, opts);
                    if !matches.is_empty() {
                        p.text = crate::replace_matches(&p.text, &matches, replacement);
                        total += matches.len();
                    }
                }
            }
        }
        total
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn has_word_boundaries(text: &str, start: usize, end: usize) -> bool {
    let left_ok = text[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !is_word_char(c));
    let right_ok = text[end..].chars().next().is_none_or(|c| !is_word_char(c));
    left_ok && right_ok
}

fn chars_eq(a: char, b: char, case_sensitive: bool) -> bool {
    if case_sensitive {
        a == b
    } else {
        a.to_lowercase().eq(b.to_lowercase())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WildToken {
    AnyMany,
    AnyOne,
    Literal(char),
}

fn parse_wildcard_pattern(pattern: &str) -> Vec<WildToken> {
    let mut tokens = Vec::new();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(esc) = chars.next() {
                    tokens.push(WildToken::Literal(esc));
                } else {
                    tokens.push(WildToken::Literal('\\'));
                }
            }
            '*' => {
                if !matches!(tokens.last(), Some(WildToken::AnyMany)) {
                    tokens.push(WildToken::AnyMany);
                }
            }
            '?' => tokens.push(WildToken::AnyOne),
            other => tokens.push(WildToken::Literal(other)),
        }
    }
    tokens
}

/// Finds the shortest non-overlapping wildcard matches inside `text`.
/// If `whole_word` is enabled, `*` will not match across whitespace or non-word
/// characters unless the pattern itself contains them, keeping word matches natural.
fn find_wildcard_matches(text: &str, pattern: &str, opts: &SearchOptions) -> Vec<(usize, usize)> {
    let tokens = parse_wildcard_pattern(pattern);
    if tokens.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let m = tokens.len();

    let match_from = |start_idx: usize| -> Option<usize> {
        let mut ti = start_idx;
        let mut pi = 0usize;
        let mut star_pi: Option<usize> = None;
        let mut star_ti = 0usize;

        while pi < m {
            match tokens[pi] {
                WildToken::AnyMany => {
                    star_pi = Some(pi);
                    star_ti = ti;
                    pi += 1;
                    // If `*` is the last token, expand lazily when possible or consume word chars.
                    if pi == m {
                        let mut end_ti = ti;
                        if opts.whole_word {
                            while end_ti < n && is_word_char(chars[end_ti].1) {
                                end_ti += 1;
                            }
                        } else {
                            end_ti = n;
                        }
                        return Some(end_ti);
                    }
                }
                WildToken::AnyOne => {
                    if ti < n {
                        ti += 1;
                        pi += 1;
                    } else {
                        return None;
                    }
                }
                WildToken::Literal(expected) => {
                    if ti < n && chars_eq(chars[ti].1, expected, opts.case_sensitive) {
                        ti += 1;
                        pi += 1;
                    } else if let Some(sp) = star_pi {
                        if star_ti < n {
                            if opts.whole_word
                                && !is_word_char(chars[star_ti].1)
                                && !is_word_char(expected)
                            {
                                return None;
                            }
                            star_ti += 1;
                            ti = star_ti;
                            pi = sp + 1;
                        } else {
                            return None;
                        }
                    } else {
                        return None;
                    }
                }
            }
        }
        Some(ti)
    };

    let mut results = Vec::new();
    let mut idx = 0usize;
    while idx < n {
        if let Some(end_idx) = match_from(idx) {
            let start_byte = chars[idx].0;
            let end_byte = if end_idx < n {
                chars[end_idx].0
            } else {
                text.len()
            };
            if end_byte > start_byte
                && (!opts.whole_word || has_word_boundaries(text, start_byte, end_byte))
            {
                results.push((start_byte, end_byte));
                idx = end_idx;
                continue;
            }
        }
        idx += 1;
    }
    results
}

fn find_matches_with_options(text: &str, query: &str, opts: &SearchOptions) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    if opts.wildcard {
        return find_wildcard_matches(text, query, opts);
    }
    let raw = vellum_core::find_all_matches(text, query, opts.case_sensitive);
    if opts.whole_word {
        raw.into_iter()
            .filter(|&(s, e)| has_word_boundaries(text, s, e))
            .collect()
    } else {
        raw
    }
}
