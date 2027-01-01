//! Checks an answer by itself, without a model: for things that are wrong whatever the question was.

use crate::artifacts;
use crate::util::cap;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub id: &'static str,
    /// For the person.
    pub title: String,
    /// For the model that has to put it right.
    pub fix: String,
}

fn found(id: &'static str, title: impl Into<String>, fix: impl Into<String>) -> Finding {
    Finding { id, title: title.into(), fix: fix.into() }
}

/// The code blocks of a Markdown text: language, code, and whether the block was closed.
fn blocks(text: &str) -> Vec<(String, String, bool)> {
    let mut out: Vec<(String, String, bool)> = Vec::new();
    let mut open: Option<(String, String)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        match &mut open {
            None => {
                if let Some(rest) = trimmed.strip_prefix("```").or_else(|| trimmed.strip_prefix("~~~")) {
                    let rest = rest.trim_start_matches(['`', '~']);
                    open = Some((rest.split_whitespace().next().unwrap_or("").to_lowercase(), String::new()));
                }
            }
            Some((_, code)) => {
                if matches!(trimmed.trim_end(), "```" | "~~~" | "````") {
                    let (language, code) = open.take().unwrap_or_default();
                    out.push((language, code, true));
                } else {
                    code.push_str(line);
                    code.push('\n');
                }
            }
        }
    }
    out.extend(open.map(|(language, code)| (language, code, false)));
    out
}

/// Phrases that stand where code or text was left out.
const LEFT_OUT: &[&str] = &[
    "rest of the code",
    "rest of your code",
    "remaining code",
    "existing code here",
    "your code here",
    "code goes here",
    "add your logic",
    "implementation here",
    "same as before",
    "unchanged code",
    "omitted for brevity",
    "lorem ipsum",
    "to be implemented",
];

fn left_out(code: &str) -> Option<String> {
    code.lines().find_map(|line| {
        let low = line.trim().to_lowercase();
        let comment = ["//", "#", "/*", "<!--", "--", "*", "{/*"].iter().any(|c| low.starts_with(c));
        let dots = comment && low.trim_start_matches(['/', '#', '*', '<', '!', '-', '{', ' ']).starts_with("...");
        (dots || LEFT_OUT.iter().any(|p| low.contains(p))).then(|| cap(line.trim(), 100))
    })
}

/// A plain number, with commas or a dollar sign allowed.
fn number(text: &str) -> Option<f64> {
    let plain: String = text.trim().trim_start_matches('$').chars().filter(|c| *c != ',').collect();
    plain.parse().ok()
}

/// Sums that are written out and wrong, like `17 x 23 = 401`.
fn wrong_sums(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let spaced: String = text
        .chars()
        .map(|c| {
            if matches!(c, '×' | '✕' | '·') {
                '*'
            } else if matches!(c, '−' | '–') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let tokens: Vec<&str> = spaced.split_whitespace().map(|t| t.trim_matches(['(', ')', '`', '~'])).collect();
    for (i, window) in tokens.windows(5).enumerate() {
        let &[a, sign, b, "=", c] = window else { continue };
        // Part of a longer sum, where this piece alone means something else.
        if i > 0 && matches!(tokens[i - 1], "+" | "-" | "*" | "/" | "x" | "÷") {
            continue;
        }
        // The same at the other end: in `2 + 3 = 1 + 4` the 1 isn't the result, nor in `= 2 million`.
        let goes_on = |next: &str| {
            next.starts_with(['+', '-', '*', '/', '÷', '^', '%', 'x', 'X']) && !next.chars().nth(1).is_some_and(char::is_alphabetic)
                || ["thousand", "million", "billion", "trillion", "percent"].iter().any(|w| next.to_lowercase().starts_with(w))
        };
        if !c.ends_with(['.', ',', ';', ':', '!', '?']) && tokens.get(i + 5).is_some_and(|next| goes_on(next)) {
            continue;
        }
        let bold = |t: &str| t.trim_matches('*').to_owned();
        let end = bold(c.trim_end_matches(['.', ',', ';', ':', '!', '?']));
        let (Some(x), Some(y), Some(z)) = (number(&bold(a)), number(&bold(b)), number(&end)) else { continue };
        let right = match sign {
            "+" => x + y,
            "-" => x - y,
            "*" | "x" | "X" => x * y,
            "/" | "÷" if y != 0.0 => x / y,
            _ => continue,
        };
        // As exact as the answer was written.
        let digits = end.split_once('.').map_or(0, |(_, d)| d.len()) as i32;
        let slack = 0.5 * 10f64.powi(-digits) + 1e-9 * right.abs();
        if (right - z).abs() > slack.max(1e-9) * 1.01 {
            let shown = format!("{right:.4}");
            out.push(format!("{} = {end}, but it is {}", [a, sign, b].join(" "), shown.trim_end_matches('0').trim_end_matches('.')));
        }
    }
    out.truncate(5);
    out
}

/// The same passage over and over is a model that got stuck.
fn repeats(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| l.len() > 24).collect();
    let mut counts = std::collections::HashMap::new();
    lines.iter().for_each(|l| *counts.entry(*l).or_insert(0usize) += 1);
    counts.values().any(|n| *n >= 6) && counts.len() * 3 < lines.len() * 2
}

fn stops_midway(text: &str) -> bool {
    let last = text.trim_end().lines().last().unwrap_or("").trim();
    let words = last.split_whitespace().count();
    // Lists and headings often end without a mark. A long sentence doesn't.
    let listed = last.starts_with(['-', '*', '#', '|', '>', '•']) || last.chars().next().is_some_and(|c| c.is_ascii_digit());
    let ends = last.chars().last().is_some_and(|c| c.is_alphanumeric() || c == ',');
    ends && ((!listed && words > 8) || last.ends_with(','))
}

pub fn answer(text: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    if text.trim().is_empty() {
        return vec![found("empty", "The answer is empty", "Your last answer was empty. Answer the request in full.")];
    }
    let blocks = blocks(text);
    let open = blocks.iter().any(|(_, _, closed)| !closed);
    if open {
        out.push(found(
            "cut_code",
            "The code stops before its end",
            "Your code block was cut off. Give the complete file again from its first line, and close the block.",
        ));
    }
    for (language, code, closed) in &blocks {
        if language == "json" && *closed {
            // Several objects, one to a line, are fine too.
            let lines = || code.lines().filter(|l| !l.trim().is_empty()).all(|l| serde_json::from_str::<Value>(l).is_ok());
            if let Err(e) = serde_json::from_str::<Value>(code) {
                if !lines() {
                    let at = format!("line {}", e.line());
                    out.push(found(
                        "bad_json",
                        format!("The JSON isn't valid ({at})"),
                        format!(
                            "Your JSON isn't valid: {} at {at}. Give valid JSON, without comments or trailing commas.",
                            cap(&e.to_string(), 120)
                        ),
                    ));
                }
            }
        }
        if let Some(line) = left_out(code) {
            out.push(found(
                "left_out",
                format!("Part of the code is left out: \u{201c}{line}\u{201d}"),
                format!("You left something out where you wrote \u{201c}{line}\u{201d}. Write that part in full."),
            ));
        }
    }
    let prose: String = {
        let mut inside = false;
        text.lines()
            .filter(|l| {
                let fence = l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~");
                inside ^= fence;
                !inside && !fence
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    for sum in wrong_sums(&prose) {
        out.push(found(
            "arithmetic",
            format!("A sum is wrong: {sum}"),
            format!("This sum is wrong: {sum}. Correct it and everything that depends on it."),
        ));
    }
    if repeats(text) {
        out.push(found("repeats", "The answer repeats itself", "Your answer repeats the same passage many times. Say each thing once."));
    }
    if !open && stops_midway(text) {
        out.push(found(
            "cut_text",
            "The answer stops in the middle of a sentence",
            "Your answer stopped in the middle of a sentence. Give the complete answer.",
        ));
    }
    if artifacts::main_draft(text).is_none()
        && blocks.iter().any(|(l, c, _)| matches!(l.as_str(), "html" | "jsx" | "tsx" | "svg") && c.lines().count() > 30)
        && !open
    {
        out.push(found("no_file", "The code isn't a complete file", "Give the code as one complete file that runs by itself."));
    }
    out.dedup_by(|a, b| a == b);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn ids(text: &str) -> Vec<&'static str> {
        answer(text).into_iter().map(|f| f.id).collect()
    }

    #[test]
    fn good_answers_pass() {
        for text in [
            "Yes, it does.",
            "Steps:\n\n- open the app\n- press start",
            "12 x 12 = 144, and 10 / 4 = 2.5. So 1,200 + 34 = 1,234.",
            "10 / 3 = 3.33 and $5.50 + $4.50 = $10.",
            "2 + 3 * 4 = 14 is right, because 3 * 4 = 12.",
            "```json\n{\"a\": 1}\n```",
            "```json\n{\"a\": 1}\n{\"a\": 2}\n```",
            "```js\nconst all = [...items]; // spread\n```\nThat copies it.",
            "The range is 3 - 5 = small in this notation.",
            "2 + 3 = 1 + 4. And 6 x 2 = 3 * 4, while 10 - 4 = 2 x 3 holds too.",
            "500 x 4000 = 2 million, and 1 / 4 = 25 percent.",
        ] {
            assert_eq!(ids(text), Vec::<&str>::new(), "{text}");
        }
    }

    #[test]
    fn faults_are_found() {
        for (text, id) in [
            ("", "empty"),
            ("```html\n<p>half", "cut_code"),
            ("```json\n{\"a\": 1,}\n```\nThere.", "bad_json"),
            ("```js\nfunction a() {\n  // ... rest of the code\n}\n```\nDone.", "left_out"),
            ("```py\n# ... existing helpers\n```\nDone.", "left_out"),
            ("So 17 x 23 = 401.", "arithmetic"),
            ("So 2 + 3 = 6, x being whole.", "arithmetic"),
            ("The total is 1,200 + 340 = 1,560 dollars.", "arithmetic"),
            ("We should look at the whole picture before we decide which of the", "cut_text"),
        ] {
            assert_eq!(ids(text), [id], "{text}");
        }
        let stuck = "This is the very same sentence once again.\n".repeat(9);
        assert!(ids(&stuck).contains(&"repeats"));
        assert!(answer("So 17 x 23 = 401.")[0].title.contains("it is 391"));
    }

    proptest! {
        #[test]
        fn nothing_makes_it_panic(text in "(```|json|\n|\\{|=| |[0-9]{1,3}|x|/|\\*|é|\\.){0,60}") {
            answer(&text);
        }
    }
}
