//! Compact local inverted-index full-text search engine for notes, mail,
//! documents, and forms — zero external dependencies, 100% offline.

use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub doc_id: usize,
    pub title: String,
    pub score: f32,
}

#[derive(Debug, Clone, Default)]
pub struct InvertedIndex {
    postings: BTreeMap<String, Vec<(usize, u32)>>,
    doc_terms: HashMap<usize, Vec<String>>,
    titles: BTreeMap<usize, String>,
    doc_lengths: HashMap<usize, u32>,
}

impl InvertedIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.postings.clear();
        self.doc_terms.clear();
        self.titles.clear();
        self.doc_lengths.clear();
    }

    /// Removes all postings and metadata for `doc_id`. Returns `true` if present.
    pub fn remove_document(&mut self, doc_id: usize) -> bool {
        let existed = self.titles.remove(&doc_id).is_some();
        self.doc_lengths.remove(&doc_id);
        if let Some(terms) = self.doc_terms.remove(&doc_id) {
            for term in terms {
                let mut remove_term = false;
                if let Some(plist) = self.postings.get_mut(&term) {
                    plist.retain(|(id, _)| *id != doc_id);
                    remove_term = plist.is_empty();
                }
                if remove_term {
                    self.postings.remove(&term);
                }
            }
        }
        existed
    }

    pub fn index_document(&mut self, doc_id: usize, title: &str, body: &str) {
        self.remove_document(doc_id);
        self.titles.insert(doc_id, title.to_string());
        let mut counts: BTreeMap<String, u32> = BTreeMap::new();
        // Title tokens get 3x weight
        for tok in tokenize(title) {
            *counts.entry(tok).or_insert(0) += 3;
        }
        let mut total = 0u32;
        for tok in tokenize(body) {
            *counts.entry(tok).or_insert(0) += 1;
            total += 1;
        }
        self.doc_lengths.insert(doc_id, total.max(1));
        let mut terms = Vec::with_capacity(counts.len());
        for (term, tf) in counts {
            self.postings
                .entry(term.clone())
                .or_default()
                .push((doc_id, tf));
            terms.push(term);
        }
        self.doc_terms.insert(doc_id, terms);
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let unique_terms: BTreeSet<String> = tokenize(query).into_iter().collect();
        if unique_terms.is_empty() {
            return Vec::new();
        }
        let total_docs = self.titles.len().max(1) as f32;
        let mut total_scores: BTreeMap<usize, f32> = BTreeMap::new();

        for term in &unique_terms {
            let allow_prefix = term.chars().count() >= 2;
            let mut exact_scores: BTreeMap<usize, f32> = BTreeMap::new();
            let mut prefix_scores: BTreeMap<usize, f32> = BTreeMap::new();

            for (indexed_term, plist) in &self.postings {
                let is_exact = indexed_term == term;
                let is_prefix = !is_exact && allow_prefix && indexed_term.starts_with(term);
                if !is_exact && !is_prefix {
                    continue;
                }
                let df = plist.len().max(1) as f32;
                let idf = ((total_docs + 1.0) / df).ln() + 1.0;
                let bonus = if is_exact { 1.0 } else { 0.65 };
                for &(doc_id, tf) in plist {
                    let len = self.doc_lengths.get(&doc_id).copied().unwrap_or(1) as f32;
                    let norm_tf = (tf as f32) / (1.0 + (len / 50.0));
                    let contribution = norm_tf * idf * bonus;
                    if is_exact {
                        exact_scores.insert(doc_id, contribution);
                    } else {
                        let entry = prefix_scores.entry(doc_id).or_insert(0.0);
                        if contribution > *entry {
                            *entry = contribution;
                        }
                    }
                }
            }

            // Use exact score when available; otherwise fall back to best prefix score (no double count).
            for (doc_id, score) in prefix_scores {
                if !exact_scores.contains_key(&doc_id) {
                    *total_scores.entry(doc_id).or_insert(0.0) += score;
                }
            }
            for (doc_id, score) in exact_scores {
                *total_scores.entry(doc_id).or_insert(0.0) += score;
            }
        }

        let mut hits: Vec<SearchHit> = total_scores
            .into_iter()
            .filter_map(|(doc_id, score)| {
                self.titles.get(&doc_id).map(|t| SearchHit {
                    doc_id,
                    title: t.clone(),
                    score,
                })
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        hits.truncate(limit);
        hits
    }

    pub fn doc_count(&self) -> usize {
        self.titles.len()
    }

    pub fn term_count(&self) -> usize {
        self.postings.len()
    }
}

pub fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| {
            if w.is_ascii() {
                w.len() >= 2
            } else {
                !w.is_empty()
            }
        })
        .map(|w| w.to_lowercase())
        .collect()
}

/// Computes Levenshtein edit distance using a rolling 2-row buffer.
pub fn levenshtein(a: &str, b: &str) -> usize {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let (short, long) = if ac.len() <= bc.len() {
        (&ac, &bc)
    } else {
        (&bc, &ac)
    };
    if short.is_empty() {
        return long.len();
    }
    let mut prev: Vec<usize> = (0..=short.len()).collect();
    let mut cur = vec![0usize; short.len() + 1];
    for (i, &cl) in long.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cs) in short.iter().enumerate() {
            let cost = usize::from(cl != cs);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[short.len()]
}

/// Computes Levenshtein edit distance, returning `None` early when it exceeds `max_dist`.
pub fn levenshtein_within(a: &str, b: &str, max_dist: usize) -> Option<usize> {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.len().abs_diff(bc.len()) > max_dist {
        return None;
    }
    let (short, long) = if ac.len() <= bc.len() {
        (&ac, &bc)
    } else {
        (&bc, &ac)
    };
    if short.is_empty() {
        return Some(long.len());
    }
    let mut prev: Vec<usize> = (0..=short.len()).collect();
    let mut cur = vec![0usize; short.len() + 1];
    for (i, &cl) in long.iter().enumerate() {
        cur[0] = i + 1;
        let mut row_min = cur[0];
        for (j, &cs) in short.iter().enumerate() {
            let cost = usize::from(cl != cs);
            let val = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
            cur[j + 1] = val;
            if val < row_min {
                row_min = val;
            }
        }
        if row_min > max_dist {
            return None;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let dist = prev[short.len()];
    (dist <= max_dist).then_some(dist)
}

/// Extracts a compact display snippet centered around the first matching query term.
pub fn extract_snippet(text: &str, query: &str, radius_chars: usize) -> String {
    let normalized: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = normalized.chars().collect();
    let total = chars.len();
    let terms = tokenize(query);
    let candidates: Vec<String> = if terms.is_empty() {
        let q = query.trim().to_lowercase();
        if q.is_empty() { Vec::new() } else { vec![q] }
    } else {
        terms
    };

    let lower_norm = normalized.to_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for cand in &candidates {
        if let Some(byte_pos) = lower_norm.find(cand.as_str()) {
            let char_pos = lower_norm[..byte_pos].chars().count();
            let char_len = cand.chars().count();
            if best.is_none_or(|(bpos, _)| char_pos < bpos) {
                best = Some((char_pos, char_len));
            }
        }
    }

    let (start, end) = match best {
        Some((pos, len)) => (
            pos.saturating_sub(radius_chars),
            (pos + len + radius_chars).min(total),
        ),
        None => (0, radius_chars.saturating_mul(2).min(total)),
    };

    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(chars[start..end].iter());
    if end < total {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverted_index_ranks_title_matches_first() {
        let mut idx = InvertedIndex::new();
        idx.index_document(0, "Quarterly Budget", "Numbers for travel and design.");
        idx.index_document(1, "Design Notes", "Budget mentioned once in passing.");
        idx.index_document(2, "Grocery List", "Apples, bread, oats.");
        let hits = idx.search("budg", 5);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].doc_id, 0);
    }

    #[test]
    fn reindex_and_remove_purge_stale_postings() {
        let mut idx = InvertedIndex::new();
        idx.index_document(1, "Old Title", "alpha beta");
        assert_eq!(idx.search("alpha", 5).len(), 1);
        idx.index_document(1, "New Title", "gamma delta");
        assert!(idx.search("alpha", 5).is_empty());
        assert_eq!(idx.search("gamma", 5).len(), 1);
        assert_eq!(idx.search("gamma", 5)[0].title, "New Title");
        assert!(idx.remove_document(1));
        assert!(!idx.remove_document(1));
        assert_eq!(idx.doc_count(), 0);
        assert_eq!(idx.term_count(), 0);
    }

    #[test]
    fn scoring_is_deterministic_without_double_count() {
        let mut idx = InvertedIndex::new();
        idx.index_document(0, "Note", "rust rustacean rustler");
        idx.index_document(1, "Note", "rust");
        let h1 = idx.search("rust", 10);
        let h2 = idx.search("rust", 10);
        assert_eq!(h1, h2);
        // Exact match alone should score equally to exact+prefix when exact is present.
        assert!((h1[0].score - h1[1].score).abs() < 0.25);

        let toks = tokenize("I a rust 本");
        assert_eq!(toks, vec!["rust", "本"]);
    }

    #[test]
    fn levenshtein_and_snippet() {
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("offline", "offlne"), 1);
        assert_eq!(levenshtein_within("kitten", "sitting", 3), Some(3));
        assert_eq!(levenshtein_within("kitten", "sitting", 2), None);
        assert_eq!(levenshtein_within("a", "abcdef", 2), None);

        let text = "Intro line with padding words before the target keyword appears here and more trailing text.";
        let snip = extract_snippet(text, "keyword", 12);
        assert!(snip.contains("keyword"));
        assert!(snip.starts_with('…'));
        assert!(snip.ends_with('…'));
        assert_eq!(extract_snippet("   ", "keyword", 10), "");
    }

    #[test]
    fn search_edge_cases_and_clear() {
        let mut idx = InvertedIndex::new();
        idx.index_document(0, "Alpha", "shared term here");
        idx.index_document(1, "Beta", "shared another term");
        idx.index_document(2, "Gamma", "unrelated words");

        assert!(idx.search("", 5).is_empty());
        assert!(idx.search("   ", 5).is_empty());
        assert!(idx.search("a", 5).is_empty());
        assert_eq!(idx.search("shared", 1).len(), 1);
        assert!(!idx.remove_document(999));

        // Removing doc 0 must keep shared postings for doc 1 intact.
        assert!(idx.remove_document(0));
        let hits = idx.search("shared", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doc_id, 1);

        // Deterministic tie-break by doc_id.
        let mut tie = InvertedIndex::new();
        tie.index_document(5, "Same", "token");
        tie.index_document(2, "Same", "token");
        let t_hits = tie.search("token", 5);
        assert_eq!(t_hits[0].doc_id, 2);
        assert_eq!(t_hits[1].doc_id, 5);

        tie.clear();
        assert_eq!(tie.doc_count(), 0);
        assert_eq!(tie.term_count(), 0);
        assert!(tie.search("token", 5).is_empty());
    }

    #[test]
    fn levenshtein_and_snippet_edge_cases() {
        assert_eq!(levenshtein("", ""), 0);
        assert_eq!(levenshtein("", "abc"), 3);
        assert_eq!(levenshtein("same", "same"), 0);
        assert_eq!(levenshtein("café", "cafe"), 1);
        assert_eq!(levenshtein_within("", "ab", 2), Some(2));
        assert_eq!(levenshtein_within("café", "cafe", 1), Some(1));

        let short = "hello world";
        assert_eq!(extract_snippet(short, "missing", 20), "hello world");
        assert_eq!(extract_snippet(short, "hello", 20), "hello world");
    }
}
