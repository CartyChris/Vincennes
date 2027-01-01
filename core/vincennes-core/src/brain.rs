//! What Vincennes remembers for the models: short facts, and the person's own reference material.
//!
//! Both stay on this Mac until a prompt is built from them. What fits a prompt is chosen by the words
//! they share with it, so no other model has to read everything first.

use crate::error::{CoreError, Result};
use crate::util::{cap, clean, new_id, now};
use crate::Inner;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

const MAX_MEMORY: usize = 1000;
const MAX_SHELF_BYTES: usize = 4 * 1024 * 1024;
const MAX_SHELF_FILES: usize = 400;
/// Characters in one piece of reference material.
const PIECE: usize = 1400;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    pub text: String,
    /// Goes into every boosted prompt, whatever it is about.
    #[serde(default)]
    pub always: bool,
    /// `person`, or the run that proposed it.
    pub source: String,
    pub created_at: String,
}

/// A set of documents the person gave as reference.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Shelf {
    pub id: String,
    pub title: String,
    pub files: BTreeMap<String, String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub shelf: String,
    pub title: String,
    pub path: String,
    pub text: String,
    pub score: f64,
}

const STOP: &[&str] = &[
    "a", "about", "all", "an", "and", "any", "are", "as", "at", "be", "but", "by", "can", "do", "does", "for", "from", "get", "give",
    "has", "have", "how", "i", "if", "in", "into", "is", "it", "its", "just", "like", "make", "me", "my", "need", "not", "of", "on", "one",
    "or", "our", "out", "please", "s", "should", "so", "some", "that", "the", "their", "them", "then", "there", "these", "they", "this",
    "to", "up", "use", "want", "was", "we", "what", "when", "where", "which", "who", "why", "will", "with", "would", "you", "your",
];

/// The words that carry meaning, in one form each.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .filter(|w| !STOP.contains(&w.as_str()))
        .map(|w| match w.strip_suffix('s') {
            Some(stem) if stem.chars().count() > 2 && !stem.ends_with('s') => stem.to_owned(),
            _ => w,
        })
        .collect()
}

/// Ranks texts by the words they share with a query (Okapi BM25). Those that share none are left out.
pub fn rank(query: &str, texts: &[String]) -> Vec<(usize, f64)> {
    let wanted: HashSet<String> = words(query).into_iter().collect();
    if wanted.is_empty() || texts.is_empty() {
        return Vec::new();
    }
    let counts: Vec<(HashMap<String, usize>, usize)> = texts
        .iter()
        .map(|t| {
            let all = words(t);
            let length = all.len();
            let mut count = HashMap::new();
            for word in all.into_iter().filter(|w| wanted.contains(w)) {
                *count.entry(word).or_insert(0) += 1;
            }
            (count, length)
        })
        .collect();
    let total = texts.len() as f64;
    let average = (counts.iter().map(|(_, l)| *l).sum::<usize>() as f64 / total).max(1.0);
    let rarity: HashMap<&String, f64> = wanted
        .iter()
        .map(|w| {
            let with = counts.iter().filter(|(c, _)| c.contains_key(w)).count() as f64;
            (w, ((total - with + 0.5) / (with + 0.5) + 1.0).ln())
        })
        .collect();
    let mut out: Vec<(usize, f64)> = counts
        .iter()
        .enumerate()
        .map(|(i, (count, length))| {
            let score = count
                .iter()
                .map(|(w, n)| {
                    let n = *n as f64;
                    rarity[w] * n * 2.2 / (n + 1.2 * (0.25 + 0.75 * *length as f64 / average))
                })
                .sum();
            (i, score)
        })
        .filter(|(_, score): &(usize, f64)| *score > 0.0)
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// Cuts a document into pieces at its paragraphs, or at lines when a paragraph is too long.
fn pieces(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut open = String::new();
    let mut push = |open: &mut String| {
        if !open.trim().is_empty() {
            out.push(open.trim_end().to_owned());
        }
        open.clear();
    };
    for paragraph in text.split("\n\n") {
        if open.len() + paragraph.len() > PIECE {
            push(&mut open);
        }
        if paragraph.len() <= PIECE {
            open.push_str(paragraph);
            open.push_str("\n\n");
            continue;
        }
        for line in paragraph.lines() {
            if open.len() + line.len() > PIECE {
                push(&mut open);
            }
            // A line without an end, like minified code, is cut hard.
            let mut rest = line;
            while rest.len() > PIECE {
                let mut at = PIECE;
                while !rest.is_char_boundary(at) {
                    at -= 1;
                }
                open.push_str(&rest[..at]);
                push(&mut open);
                rest = &rest[at..];
            }
            open.push_str(rest);
            open.push('\n');
        }
        open.push('\n');
    }
    push(&mut open);
    out
}

#[derive(Deserialize)]
pub struct SaveMemory {
    id: Option<String>,
    text: String,
    #[serde(default)]
    always: bool,
}

#[derive(Deserialize)]
pub struct SaveShelf {
    id: Option<String>,
    title: String,
    #[serde(default)]
    files: BTreeMap<String, String>,
}

impl Inner {
    pub fn memory_list(&self) -> Result<Vec<Memory>> {
        self.store.docs("memory")
    }

    pub fn memory_save(&self, args: SaveMemory) -> Result<Memory> {
        let old = args.id.map(|id| self.store.doc::<Memory>("memory", &id)).transpose()?;
        self.remember(&args.text, args.always, "person", old)
    }

    pub fn remember(&self, text: &str, always: bool, source: &str, old: Option<Memory>) -> Result<Memory> {
        let text = clean(text, 1000);
        if text.is_empty() {
            return Err(CoreError::invalid("Write what should be remembered."));
        }
        let all = self.memory_list()?;
        if let (None, Some(same)) = (&old, all.iter().find(|m| m.text.eq_ignore_ascii_case(&text))) {
            return Ok(same.clone());
        }
        if old.is_none() && all.len() >= MAX_MEMORY {
            return Err(CoreError::invalid(format!("Vincennes remembers up to {MAX_MEMORY} things. Delete some first.")));
        }
        let memory = Memory {
            id: old.as_ref().map_or_else(new_id, |o| Ok(o.id.clone()))?,
            text,
            always,
            source: old.as_ref().map_or_else(|| source.to_owned(), |o| o.source.clone()),
            created_at: old.map_or_else(now, |o| o.created_at),
        };
        self.store.put_doc("memory", &cap(&memory.text, 200), &Value::Null, &memory)?;
        Ok(memory)
    }

    /// What is worth knowing for a request: everything marked `always`, then the closest.
    pub fn recall(&self, query: &str, most: usize) -> Result<Vec<Memory>> {
        let (mut out, rest): (Vec<Memory>, Vec<Memory>) = self.memory_list()?.into_iter().partition(|m| m.always);
        let texts: Vec<String> = rest.iter().map(|m| m.text.clone()).collect();
        out.extend(rank(query, &texts).into_iter().map(|(i, _)| rest[i].clone()));
        out.truncate(most);
        Ok(out)
    }

    /// Everything but the texts, which can be long.
    fn shelf_summary(shelf: &Shelf) -> Value {
        json!({"id": shelf.id, "title": shelf.title, "created_at": shelf.created_at,
            "files": shelf.files.iter().map(|(p, t)| json!({"path": p, "bytes": t.len()})).collect::<Vec<_>>()})
    }

    pub fn shelf_list(&self) -> Result<Vec<Value>> {
        self.store.summaries("shelf")
    }

    /// Adds files to a new or an old shelf. A file with the same name is replaced.
    pub fn shelf_save(&self, args: SaveShelf) -> Result<Value> {
        let old = args.id.map(|id| self.store.doc::<Shelf>("shelf", &id)).transpose()?;
        let title = clean(&args.title, 120);
        if title.is_empty() {
            return Err(CoreError::invalid("Give this set of documents a name."));
        }
        let mut files = old.as_ref().map(|o| o.files.clone()).unwrap_or_default();
        for (path, text) in args.files {
            let path = clean(&path, 200);
            if text.contains('\0') {
                return Err(CoreError::invalid(format!("{path} isn't a text file.")).hint("Text, Markdown, code, CSV and HTML files work."));
            }
            files.insert(path, text);
        }
        if files.len() > MAX_SHELF_FILES || files.values().map(String::len).sum::<usize>() > MAX_SHELF_BYTES {
            return Err(CoreError::invalid("One set can hold 400 files and 4 MB of text."));
        }
        let shelf = Shelf {
            id: old.as_ref().map_or_else(new_id, |o| Ok(o.id.clone()))?,
            title,
            files,
            created_at: old.map_or_else(now, |o| o.created_at),
        };
        let summary = Self::shelf_summary(&shelf);
        self.store.put_doc("shelf", &shelf.title, &summary, &shelf)?;
        Ok(summary)
    }

    pub fn shelf_remove_file(&self, id: &str, path: &str) -> Result<Value> {
        let mut shelf: Shelf = self.store.doc("shelf", id)?;
        shelf.files.remove(path);
        let summary = Self::shelf_summary(&shelf);
        self.store.put_doc("shelf", &shelf.title, &summary, &shelf)?;
        Ok(summary)
    }

    /// The closest pieces of reference material, within a number of characters. No ids means every shelf.
    pub fn look_up(&self, query: &str, shelves: &[String], room: usize) -> Result<Vec<Piece>> {
        let mut all: Vec<Piece> = Vec::new();
        for shelf in self.store.docs::<Shelf>("shelf")? {
            if !shelves.is_empty() && !shelves.contains(&shelf.id) {
                continue;
            }
            for (path, text) in &shelf.files {
                all.extend(pieces(text).into_iter().map(|text| Piece {
                    shelf: shelf.id.clone(),
                    title: shelf.title.clone(),
                    path: path.clone(),
                    text,
                    score: 0.0,
                }));
            }
        }
        // The name of a file says what it is about, so it counts too.
        let texts: Vec<String> = all.iter().map(|p| format!("{} {} {}", p.title, p.path, p.text)).collect();
        let (mut out, mut used, mut best) = (Vec::new(), 0, 0.0);
        for (i, score) in rank(query, &texts) {
            best = f64::max(best, score);
            // A piece that shares only a common word with the question is noise.
            if score < best * 0.35 || used + all[i].text.len() > room {
                if out.is_empty() && score >= best * 0.35 {
                    out.push(Piece { score, text: cap(&all[i].text, room), ..all[i].clone() });
                }
                break;
            }
            used += all[i].text.len();
            out.push(Piece { score, ..all[i].clone() });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_closest_text_comes_first() {
        let texts = ["Cats sleep all day.", "The tide turns twice a day.", "Tide tables list the tides for a harbor."].map(str::to_owned);
        let order: Vec<usize> = rank("when is the next tide?", &texts).into_iter().map(|(i, _)| i).collect();
        assert_eq!(order, [2, 1]);
        assert!(rank("what about it", &texts).is_empty());
        assert!(rank("tide", &[]).is_empty());
    }

    #[test]
    fn words_come_in_one_form() {
        assert_eq!(words("The TIDES, a boss's bus!"), ["tide", "boss", "bus"].map(str::to_owned));
    }

    proptest! {
        #[test]
        fn pieces_lose_no_words(text in "[a-zé]{1,12}([ \n]{1,3}[a-zé日]{1,900}){0,12}") {
            let whole: String = text.split_whitespace().collect();
            let parts = pieces(&text);
            prop_assert!(parts.iter().all(|p| p.len() <= PIECE + 2));
            let again: String = parts.iter().flat_map(|p| p.split_whitespace()).collect();
            prop_assert_eq!(again, whole);
        }
    }
}
