// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `app-network` rule: the Qt app holds no network class at all, so every server request goes
//! through pl-sync and its read-only transport.
//! - Files under `app/` ending in `.cpp`, `.h`, `.qml`, `.js` or `.mjs` are read as tokens: `//`
//!   and `/* */` comments never count, while string literals do (a class name in a string can
//!   still be instantiated). A finding is one of the identifiers in `BANNED`, as a whole token
//!   (`QQmlEngine::networkAccessManager()` included).
//! - `CMakeLists.txt` and `*.cmake` files under `app/` may not link Qt's network module: a
//!   `Qt<anything>::Network*`, `::WebSockets` or `::HttpServer` token outside a `#` comment
//!   (`Qt6::Network`, `Qt::Network`, `Qt6::NetworkAuth`,
//!   `Qt${QT_VERSION_MAJOR}::Network`) is a finding.

use super::{Finding, read_dir, rel};
use std::path::{Path, PathBuf};

const RULE: &str = "app-network";
const BANNED: [&str; 11] = [
    "XMLHttpRequest",
    "QNetworkAccessManager",
    "networkAccessManager",
    "QRestAccessManager",
    "QNetworkRequest",
    "QNetworkReply",
    "QNetworkRequestFactory",
    "QtNetwork",
    "QTcpSocket",
    "QSslSocket",
    "QWebSocket",
];
const EXTENSIONS: [&str; 5] = ["cpp", "h", "qml", "js", "mjs"];

/// Every finding under `root/app` (none when there is no `app/`).
pub(super) fn check(root: &Path) -> Result<Vec<Finding>, String> {
    let app = root.join("app");
    if !app.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    collect(&app, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut findings = Vec::new();
    for (path, kind) in files {
        let file = rel(root, &path);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?;
        let detail = match kind {
            Kind::Source => identifiers(&text)
                .into_iter()
                .find(|word| BANNED.contains(word))
                .map(|found| format!("identifier `{found}`")),
            Kind::Cmake => cmake_network_link(&text).map(|t| format!("links Qt Network (`{t}`)")),
        };
        if let Some(detail) = detail {
            findings.push(Finding {
                file,
                rule: RULE,
                detail,
            });
        }
    }
    Ok(findings)
}

#[derive(Clone, Copy)]
enum Kind {
    Source,
    Cmake,
}

fn collect(dir: &Path, out: &mut Vec<(PathBuf, Kind)>) -> Result<(), String> {
    for path in read_dir(dir)? {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            collect(&path, out)?;
        } else if name == "CMakeLists.txt" || extension == "cmake" {
            out.push((path, Kind::Cmake));
        } else if EXTENSIONS.contains(&extension) {
            out.push((path, Kind::Source));
        }
    }
    Ok(())
}

/// The first `Qt<anything>::Network` token outside `#` comments (`#[[ .. ]]` bracket comments too).
fn cmake_network_link(text: &str) -> Option<&str> {
    let mut code = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('#') {
        code.push_str(rest.get(..at).unwrap_or_default());
        let after = rest.get(at..).unwrap_or_default();
        rest = if let Some(bracket) = after.strip_prefix("#[[") {
            bracket
                .find("]]")
                .map_or("", |end| bracket.get(end + 2..).unwrap_or_default())
        } else {
            after
                .find('\n')
                .map_or("", |end| after.get(end..).unwrap_or_default())
        };
        code.push(' ');
    }
    code.push_str(rest);
    let delimiter = |c: char| c.is_whitespace() || matches!(c, '(' | ')' | '"' | ';');
    let found = code.split(delimiter).find(|token| {
        token.starts_with("Qt")
            && token.rsplit_once("::").is_some_and(|(_, module)| {
                module.starts_with("Network") || matches!(module, "WebSockets" | "HttpServer")
            })
    })?;
    // Return the token as it appears in `text` (it is a substring of `code`, not of `text`).
    text.split(delimiter).find(|t| *t == found)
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
    use super::{cmake_network_link, identifiers};

    #[test]
    fn cmake_network_links_are_found_outside_comments() {
        assert_eq!(
            cmake_network_link("# Qt6::Network\n#[[ Qt::Network\n]] Qt6::Quick"),
            None
        );
        assert_eq!(
            cmake_network_link("target_link_libraries(a Qt6::NetworkAuth)"),
            Some("Qt6::NetworkAuth")
        );
        assert_eq!(
            cmake_network_link("x \"Qt::WebSockets\""),
            Some("Qt::WebSockets")
        );
        assert_eq!(cmake_network_link("Qt6::Gui MyQt::Networking_off"), None);
    }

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
