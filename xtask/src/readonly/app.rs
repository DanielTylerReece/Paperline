// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `app-network` rule: the Qt app has no network client of its own, so every server request
//! goes through pl-sync and its read-only transport. Files under `app/` ending in `.cpp`, `.h`,
//! `.qml`, `.js` or `.mjs` are read as tokens: `//` and `/* */` comments never count, while string
//! literals do (a class name in a string can still be instantiated). A finding is one of the
//! identifiers below, as a whole token.

use super::{Finding, read_dir, rel};
use std::path::{Path, PathBuf};

const RULE: &str = "app-network";
const BANNED: [&str; 2] = ["XMLHttpRequest", "QNetworkAccessManager"];
const EXTENSIONS: [&str; 5] = ["cpp", "h", "qml", "js", "mjs"];

/// Every finding under `root/app` (none when there is no `app/`).
pub(super) fn check(root: &Path) -> Result<Vec<Finding>, String> {
    let app = root.join("app");
    if !app.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    collect(&app, &mut files)?;
    files.sort();
    let mut findings = Vec::new();
    for path in files {
        let file = rel(root, &path);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?;
        if let Some(found) = identifiers(&text)
            .into_iter()
            .find(|word| BANNED.contains(word))
        {
            findings.push(Finding {
                file,
                rule: RULE,
                detail: format!("identifier `{found}`"),
            });
        }
    }
    Ok(findings)
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for path in read_dir(dir)? {
        if path.is_dir() {
            collect(&path, out)?;
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTENSIONS.contains(&e))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// The identifier-shaped words of `text` outside comments, string contents included. A `//` or
/// `/*` inside a string literal ("...", '...' or `...`) does not start a comment.
fn identifiers(text: &str) -> Vec<&str> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Code,
        Line,
        Block,
        Str(u8),
    }
    let bytes = text.as_bytes();
    let mut state = State::Code;
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let next = bytes.get(i + 1).copied();
        let in_word = b.is_ascii_alphanumeric() || b == b'_';
        let visible = matches!(state, State::Code | State::Str(_));
        if visible && in_word {
            start.get_or_insert(i);
        } else if let Some(s) = start.take()
            && let Some(word) = text.get(s..i)
        {
            words.push(word);
        }
        match state {
            State::Code => match (b, next) {
                (b'/', Some(b'/')) => {
                    state = State::Line;
                    i += 1;
                }
                (b'/', Some(b'*')) => {
                    state = State::Block;
                    i += 1;
                }
                (b'"' | b'\'' | b'`', _) => state = State::Str(b),
                _ => {}
            },
            State::Line => {
                if b == b'\n' {
                    state = State::Code;
                }
            }
            State::Block => {
                if b == b'*' && next == Some(b'/') {
                    state = State::Code;
                    i += 1;
                }
            }
            State::Str(quote) => {
                if b == b'\\' {
                    // An escape: the next character is part of the string, never its end. It ends
                    // any word first, as `\n` does in "a\nb".
                    if let Some(s) = start.take()
                        && let Some(word) = text.get(s..i)
                    {
                        words.push(word);
                    }
                    i += 1;
                } else if b == quote {
                    state = State::Code;
                }
            }
        }
        i += 1;
    }
    if let Some(s) = start
        && matches!(state, State::Code | State::Str(_))
        && let Some(word) = text.get(s..)
    {
        words.push(word);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::identifiers;

    #[test]
    fn comments_are_skipped_and_strings_are_read() {
        let text = "a // b\nc /* d */ \"e // f\" 'g' `h /* i` j\\\"k";
        assert_eq!(
            identifiers(text),
            ["a", "c", "e", "f", "g", "h", "i", "j", "k"]
        );
    }

    #[test]
    fn an_escape_inside_a_string_neither_ends_it_nor_joins_words() {
        assert_eq!(identifiers("\"x\\\"y\\nz\" w"), ["x", "y", "z", "w"]);
    }
}
