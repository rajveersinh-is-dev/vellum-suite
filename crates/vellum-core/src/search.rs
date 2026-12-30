//! Compact local inverted-index full-text search engine for notes, mail,
//! documents, and forms — zero external dependencies, 100% offline.

use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub doc_id: usize,
    pub title: String,
    pub score: f32,
}

#[derive(Debug, Clone, Default)]
pub struct InvertedIndex {
    postings: HashMap<String, Vec<(usize, u32)>>,
    titles: BTreeMap<usize, String>,
    doc_lengths: HashMap<usize, u32>,
}

impl InvertedIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.postings.clear();
        self.titles.clear();
        self.doc_lengths.clear();
    }

    pub fn index_document(&mut self, doc_id: usize, title: &str, body: &str) {
        self.titles.insert(doc_id, title.to_string());
        let mut counts: HashMap<String, u32> = HashMap::new();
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
        for (term, tf) in counts {
            let list = self.postings.entry(term).or_default();
            if let Some(pos) = list.iter().position(|(id, _)| *id == doc_id) {
                list[pos].1 = tf;
            } else {
                list.push((doc_id, tf));
            }
        }
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let terms: Vec<String> = tokenize(query);
        if terms.is_empty() {
            return Vec::new();
        }
        let total_docs = self.titles.len().max(1) as f32;
        let mut scores: HashMap<usize, f32> = HashMap::new();

        for term in &terms {
            // Exact + prefix matches
            let mut seen_docs: HashSet<usize> = HashSet::new();
            for (indexed_term, plist) in &self.postings {
                if indexed_term == term || (term.len() >= 2 && indexed_term.starts_with(term)) {
                    let df = plist.len().max(1) as f32;
                    let idf = ((total_docs + 1.0) / df).ln() + 1.0;
                    let exact_bonus = if indexed_term == term { 1.0 } else { 0.65 };
                    for &(doc_id, tf) in plist {
                        if seen_docs.insert(doc_id) || indexed_term == term {
                            let len = self.doc_lengths.get(&doc_id).copied().unwrap_or(1) as f32;
                            let norm_tf = (tf as f32) / (1.0 + (len / 50.0));
                            *scores.entry(doc_id).or_insert(0.0) += norm_tf * idf * exact_bonus;
                        }
                    }
                }
            }
        }

        let mut hits: Vec<SearchHit> = scores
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
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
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
        .filter(|w| w.len() >= 2)
        .map(|w| w.to_lowercase())
        .collect()
}

/// Computes Levenshtein edit distance for offline spellcheck suggestions.
pub fn levenshtein(a: &str, b: &str) -> usize {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.is_empty() {
        return bc.len();
    }
    if bc.is_empty() {
        return ac.len();
    }
    let mut prev: Vec<usize> = (0..=bc.len()).collect();
    let mut cur = vec![0usize; bc.len() + 1];
    for (i, &ca) in ac.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in bc.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[bc.len()]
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
    fn levenshtein_distance() {
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("offline", "offlne"), 1);
    }
}
