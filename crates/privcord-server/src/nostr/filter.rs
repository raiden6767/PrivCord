//! Subscription filters (NIP-01).

use super::event::{Event, Id};
use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// Lowercase hex, whole or a prefix.
    pub ids: Vec<String>,
    pub authors: Vec<String>,
    pub kinds: Vec<u64>,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub limit: Option<usize>,
    /// `#x` filters: the letter and the accepted values.
    pub tags: Vec<(char, Vec<String>)>,
    /// NIP-50: lowercase words that must all appear in the content (`key:value` extensions are ignored).
    pub search: Vec<String>,
}

fn strings(v: &Value) -> Result<Vec<String>, &'static str> {
    v.as_array()
        .ok_or("invalid: filter list is not an array")?
        .iter()
        .map(|x| {
            x.as_str()
                .map(str::to_owned)
                .ok_or("invalid: filter list holds a non-string")
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|mut v| {
            // Repeated values match nothing more but would each cost an index scan.
            v.sort_unstable();
            v.dedup();
            v
        })
}

fn is_hex_prefix(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Filter {
    pub fn parse(v: &Value) -> Result<Self, &'static str> {
        let o = v.as_object().ok_or("invalid: filter is not an object")?;
        let mut f = Self::default();
        for (k, val) in o {
            match k.as_str() {
                "ids" => f.ids = strings(val)?,
                "authors" => f.authors = strings(val)?,
                "kinds" => {
                    f.kinds = val
                        .as_array()
                        .ok_or("invalid: kinds is not an array")?
                        .iter()
                        .map(|x| x.as_u64().ok_or("invalid: a kind is not a number"))
                        .collect::<Result<_, _>>()?;
                    f.kinds.sort_unstable();
                    f.kinds.dedup();
                }
                "since" => f.since = Some(val.as_i64().ok_or("invalid: bad since")?),
                "until" => f.until = Some(val.as_i64().ok_or("invalid: bad until")?),
                "limit" => {
                    f.limit = Some(
                        usize::try_from(val.as_u64().ok_or("invalid: bad limit")?)
                            .unwrap_or(usize::MAX),
                    )
                }
                "search" => {
                    f.search = val
                        .as_str()
                        .ok_or("invalid: search is not a string")?
                        .split_whitespace()
                        .filter(|w| !w.contains(':'))
                        .take(8)
                        .map(str::to_lowercase)
                        .collect();
                }
                other => {
                    let mut chars = other.chars();
                    if let (Some('#'), Some(c), None) = (chars.next(), chars.next(), chars.next()) {
                        if c.is_ascii_alphabetic() {
                            f.tags.push((c, strings(val)?));
                        }
                    }
                    // Anything else (unknown extensions) is ignored, as most relays do.
                }
            }
        }
        if f.ids.iter().chain(&f.authors).any(|s| !is_hex_prefix(s)) {
            return Err("invalid: ids and authors must be lowercase hex");
        }
        Ok(f)
    }

    /// Whether `e` satisfies everything but `limit`.
    pub fn matches(&self, e: &Event) -> bool {
        if self.since.is_some_and(|s| e.created_at < s)
            || self.until.is_some_and(|u| e.created_at > u)
        {
            return false;
        }
        if !self.kinds.is_empty() && !self.kinds.contains(&e.kind) {
            return false;
        }
        if !self.ids.is_empty() {
            let id = super::event::hex(&e.id);
            if !self.ids.iter().any(|p| id.starts_with(p.as_str())) {
                return false;
            }
        }
        if !self.authors.is_empty() {
            let pk = super::event::hex(&e.pubkey);
            if !self.authors.iter().any(|p| pk.starts_with(p.as_str())) {
                return false;
            }
        }
        if !self.search.is_empty() {
            let text = e.content.to_lowercase();
            if !self.search.iter().all(|w| text.contains(w.as_str())) {
                return false;
            }
        }
        self.tags.iter().all(|(name, values)| {
            e.tags.iter().any(|t| {
                t.first()
                    .is_some_and(|n| n.len() == 1 && n.starts_with(*name))
                    && t.get(1).is_some_and(|v| values.contains(v))
            })
        })
    }

    /// How many values this filter carries (each is checked against every candidate event).
    pub fn value_count(&self) -> usize {
        self.ids.len()
            + self.authors.len()
            + self.kinds.len()
            + self.tags.iter().map(|(_, v)| v.len()).sum::<usize>()
    }

    /// An id when the filter names exactly one whole event.
    pub fn exact_ids(&self) -> Option<Vec<Id>> {
        if self.ids.is_empty() || self.ids.iter().any(|s| s.len() != 64) {
            return None;
        }
        self.ids.iter().map(|s| super::event::unhex(s)).collect()
    }
}

pub fn any_match(filters: &[Filter], e: &Event) -> bool {
    filters.iter().any(|f| f.matches(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_values_are_kept_once() -> Result<(), &'static str> {
        let f = Filter::parse(&serde_json::json!({
            "kinds": [1, 1, 7, 1], "authors": ["ab", "ab"], "#e": ["x", "x", "y"],
        }))?;
        assert_eq!(f.kinds, vec![1, 7]);
        assert_eq!(f.authors, vec!["ab".to_owned()]);
        assert_eq!(f.tags, vec![('e', vec!["x".to_owned(), "y".to_owned()])]);
        Ok(())
    }
}
