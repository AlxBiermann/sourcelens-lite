//! Turns a free-text query into lexical groups, identifier candidates and highlight terms.

use crate::index::store::camel_parts;

/// Characters of a query that are planned and embedded; the rest is ignored.
pub const MAX_QUERY_CHARS: usize = 512;
const MAX_SYMBOL_CANDIDATES: usize = 4;
/// More groups make one request expensive (every group is a prefix term over the whole index).
pub const MAX_GROUPS: usize = 16;
/// Suffix rules for the stemmed variant of a natural-language word, tried in order.
const STEM_RULES: &[(&str, &str)] = &[("ies", "y"), ("es", ""), ("s", ""), ("ed", ""), ("ing", "")];
/// A stem must keep at least this many chars.
const MIN_STEM_CHARS: usize = 3;

const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "of", "in", "on", "to", "for", "is", "are", "was", "be", "how", "what",
    "where", "which", "why", "when", "does", "do", "did", "can", "i", "we", "it", "this", "that",
    "and", "or", "with", "from", "at", "as", "by",
];

/// One query token: matched as a whole (prefix), as its stemmed variant, or as all of its
/// identifier parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub whole: String,
    /// Stem of a natural-language word (`retries` → `retry`); `None` for code-like words.
    pub variant: Option<String>,
    pub parts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPlan {
    /// At most [`MAX_GROUPS`].
    pub groups: Vec<Group>,
    pub symbol_candidates: Vec<String>,
    pub terms: Vec<String>,
}

/// `retries` → `retry`, `handled` → `handl`, `users` → `user`; `None` when no rule leaves
/// [`MIN_STEM_CHARS`].
fn stem(word: &str) -> Option<String> {
    STEM_RULES.iter().find_map(|(suffix, replacement)| {
        let base = word.strip_suffix(suffix)?;
        (base.chars().count() >= MIN_STEM_CHARS).then(|| format!("{base}{replacement}"))
    })
}

fn is_code_like(word: &str) -> bool {
    word.contains('_')
        || word.contains("::")
        || word.contains('.')
        || word.contains('/')
        || word.chars().any(char::is_numeric)
        || word.chars().skip(1).any(char::is_uppercase)
}

/// Two or more words, at least one of them a plain word: a phrase or question that a reranker can
/// order better. A search for one name or keyword keeps the order of the symbol and text channels.
pub fn is_phrase(query: &str) -> bool {
    let mut words = query.split_whitespace();
    let plain = words.clone().any(|word| !is_code_like(word));
    plain && words.nth(1).is_some()
}

/// `None` when the query has no usable token.
pub fn plan(query: &str) -> Option<QueryPlan> {
    let query: String = query.trim().chars().take(MAX_QUERY_CHARS).collect();
    let query = query.trim();

    let mut candidates: Vec<(Group, bool)> = Vec::new();
    for word in query.split_whitespace() {
        let code_like = is_code_like(word);
        for piece in word.split(|c: char| !c.is_alphanumeric()) {
            if piece.chars().count() < 2 {
                continue;
            }
            let parts = camel_parts(piece);
            let parts = if parts.len() > 1 { parts } else { Vec::new() };
            let whole = piece.to_lowercase();
            let variant = if code_like { None } else { stem(&whole) };
            candidates.push((
                Group {
                    whole,
                    variant,
                    parts,
                },
                code_like,
            ));
        }
    }

    let is_stop = |(group, code_like): &(Group, bool)| {
        !code_like && STOP_WORDS.contains(&group.whole.as_str())
    };
    let drop_stop_words = candidates.iter().any(|candidate| !is_stop(candidate));
    let mut groups: Vec<Group> = Vec::new();
    for candidate in candidates {
        if drop_stop_words && is_stop(&candidate) {
            continue;
        }
        if groups.iter().any(|group| group.whole == candidate.0.whole) {
            continue;
        }
        groups.push(candidate.0);
        if groups.len() == MAX_GROUPS {
            break;
        }
    }
    if groups.is_empty() {
        return None;
    }

    let mut terms: Vec<String> = Vec::new();
    for group in &groups {
        let words = std::iter::once(&group.whole)
            .chain(&group.variant)
            .chain(&group.parts);
        for term in words {
            if !terms.contains(term) {
                terms.push(term.clone());
            }
        }
    }

    let mut symbol_candidates: Vec<String> = Vec::new();
    let whole_query = (!query.contains(char::is_whitespace)).then_some(query);
    let code_words = query.split_whitespace().filter(|word| is_code_like(word));
    for candidate in whole_query.into_iter().chain(code_words) {
        let candidate = candidate.strip_suffix("()").unwrap_or(candidate);
        if candidate.is_empty() || symbol_candidates.iter().any(|c| c == candidate) {
            continue;
        }
        symbol_candidates.push(candidate.to_string());
        if symbol_candidates.len() == MAX_SYMBOL_CANDIDATES {
            break;
        }
    }

    Some(QueryPlan {
        groups,
        symbol_candidates,
        terms,
    })
}
