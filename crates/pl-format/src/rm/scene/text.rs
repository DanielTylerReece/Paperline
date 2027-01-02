// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed text as paragraphs (R3 §2.4 RootText): the item sequence in CRDT order, inline format
//! codes (1 bold on, 2 bold off, 3 italic on, 4 italic off), and paragraph styles keyed by the
//! id of the `\n` that starts each paragraph (`0:0` for the first).
//!
//! Cost is linear in the stored text plus `p log p` in the pieces: every piece of one item is
//! sliced in one forward pass over that item's characters, never by re-walking from its start.

use super::seq::{self, Entry, Piece};
use super::{Paragraph, ParagraphStyle, TextRun, TextView};
use crate::crdt::CrdtId;
use crate::rm::blocks::{RootText, TextItem, TextStyle, TextValue};
use std::collections::HashMap;
use std::str::CharIndices;

/// Ids an item occupies: one per character of a live run (Unicode scalar values, as rmscene
/// counts them), one for a format code, the run length for a deleted run; never 0.
pub(super) fn span(item: &TextItem) -> u64 {
    if item.deleted_length > 0 {
        return u64::from(item.deleted_length);
    }
    match &item.value {
        TextValue::Text(s) => u64::try_from(s.chars().count()).unwrap_or(u64::MAX).max(1),
        TextValue::Format(_) => 1,
    }
}

/// A forward-only character position in one string.
struct CharCursor<'s> {
    s: &'s str,
    chars: CharIndices<'s>,
    at_char: u64,
    at_byte: usize,
}

impl<'s> CharCursor<'s> {
    fn new(s: &'s str) -> CharCursor<'s> {
        CharCursor {
            s,
            chars: s.char_indices(),
            at_char: 0,
            at_byte: 0,
        }
    }

    /// Byte offset of character `target`, or the end of the string past it. Never moves back:
    /// a target behind the cursor answers the cursor's position.
    fn byte_of(&mut self, target: u64) -> usize {
        while self.at_char < target {
            match self.chars.next() {
                Some((at, c)) => {
                    self.at_byte = at + c.len_utf8();
                    self.at_char += 1;
                }
                None => {
                    self.at_byte = self.s.len();
                    break;
                }
            }
        }
        self.at_byte
    }

    /// Characters `from .. from + len` (clamped to the end); `from` at or past the cursor.
    fn slice(&mut self, from: u64, len: u64) -> &'s str {
        let a = self.byte_of(from);
        let b = self.byte_of(from.saturating_add(len));
        self.s.get(a..b).unwrap_or("")
    }
}

/// Characters `from .. from + len` of `s` (clamped to its end): one slice through a fresh
/// cursor, for the tests (`build` slices every piece of an item through one cursor).
#[cfg(test)]
pub(super) fn char_range(s: &str, from: u64, len: u64) -> &str {
    CharCursor::new(s).slice(from, len)
}

/// The text of every live text piece (`""` for the others), indexed like `pieces`.
fn piece_texts<'f>(root: &'f RootText, pieces: &[Piece]) -> Vec<&'f str> {
    let mut out = vec![""; pieces.len()];
    // Pieces of one item, offsets ascending, so each item's string is walked once.
    let mut by_place: Vec<usize> = (0..pieces.len()).collect();
    by_place.sort_unstable_by_key(|&i| pieces.get(i).map(|p| (p.entry, p.offset)));
    let mut cursor: Option<(usize, CharCursor<'f>)> = None;
    for i in by_place {
        let Some(p) = pieces.get(i) else { continue };
        let Some(TextItem {
            value: TextValue::Text(s),
            deleted_length: 0,
            ..
        }) = root.items.get(p.entry)
        else {
            continue;
        };
        if cursor.as_ref().is_none_or(|(entry, _)| *entry != p.entry) {
            cursor = Some((p.entry, CharCursor::new(s)));
        }
        if let (Some((_, c)), Some(slot)) = (cursor.as_mut(), out.get_mut(i)) {
            *slot = c.slice(p.offset, p.len);
        }
    }
    out
}

/// The winning style write per paragraph: higher `(counter, author)`; a tie keeps the first [I].
pub(super) fn latest_styles(styles: &[TextStyle]) -> HashMap<CrdtId, &TextStyle> {
    let mut out: HashMap<CrdtId, &TextStyle> = HashMap::new();
    for s in styles {
        match out.get(&s.char_id) {
            Some(old) if (old.ts.counter, old.ts.author) >= (s.ts.counter, s.ts.author) => {}
            _ => {
                out.insert(s.char_id, s);
            }
        }
    }
    out
}

/// The paragraph style for a style register (R3 §2.4; R5 §1.2 mapping [I]). RISK: the code-3
/// heading split is to be checked with one tablet-written sample of each (R5 §1.2).
pub(super) fn paragraph_style(style: Option<&TextStyle>) -> ParagraphStyle {
    let Some(s) = style else {
        return ParagraphStyle::Body;
    };
    let level = |default: u8| match s.f3 {
        Some(f3) => u8::try_from(f3.checked_sub(0x20).unwrap_or(f3)).unwrap_or(u8::MAX),
        None => default,
    };
    match s.style {
        0 | 1 => ParagraphStyle::Body,
        2 => ParagraphStyle::Title,
        3 if (s.f2, s.f3) == (Some(2), Some(3)) => ParagraphStyle::Heading,
        3 => ParagraphStyle::Subheading,
        4 => ParagraphStyle::Bullet { level: level(0) },
        5 => ParagraphStyle::Bullet { level: level(1) },
        6 => ParagraphStyle::Checkbox {
            level: level(0),
            checked: false,
        },
        7 => ParagraphStyle::Checkbox {
            level: level(0),
            checked: true,
        },
        10 => ParagraphStyle::Numbered { level: level(0) },
        11 => ParagraphStyle::Numbered { level: level(1) },
        other => ParagraphStyle::Other(u32::from(other)),
    }
}

fn id_at(first: CrdtId, offset: u64) -> CrdtId {
    CrdtId {
        author: first.author,
        counter: first.counter.saturating_add(offset),
    }
}

fn push_run<'f>(
    paragraphs: &mut [Paragraph<'f>],
    text: Option<&'f str>,
    first_id: CrdtId,
    bold: bool,
    italic: bool,
) {
    if let (Some(text), Some(p)) = (text.filter(|t| !t.is_empty()), paragraphs.last_mut()) {
        p.runs.push(TextRun {
            text,
            first_id,
            bold,
            italic,
        });
    }
}

/// The text view of a RootText block, and whether its sequence had unresolved origins.
pub(super) fn build(root: &RootText) -> (TextView<'_>, bool) {
    let entries: Vec<Entry> = root
        .items
        .iter()
        .map(|item| Entry {
            id: item.id,
            span: span(item),
            left: item.left,
            right: item.right,
        })
        .collect();
    let ordered = seq::order(&entries);
    let texts = piece_texts(root, &ordered.pieces);
    let styles = latest_styles(&root.styles);
    let style_of = |id: CrdtId| paragraph_style(styles.get(&id).copied());
    let mut paragraphs = vec![Paragraph {
        start_id: CrdtId::NULL,
        style: style_of(CrdtId::NULL),
        runs: Vec::new(),
    }];
    let (mut bold, mut italic) = (false, false);
    for (piece, &text) in ordered.pieces.iter().zip(&texts) {
        let Some(item) = root.items.get(piece.entry) else {
            continue;
        };
        if item.deleted_length > 0 {
            continue;
        }
        match &item.value {
            TextValue::Format(1) => bold = true,
            TextValue::Format(2) => bold = false,
            TextValue::Format(3) => italic = true,
            TextValue::Format(4) => italic = false,
            TextValue::Format(_) => {}
            TextValue::Text(_) => {
                let (mut seg_byte, mut seg_char, mut pos) = (0usize, 0u64, 0u64);
                for (byte, ch) in text.char_indices() {
                    if ch == '\n' {
                        push_run(
                            &mut paragraphs,
                            text.get(seg_byte..byte),
                            id_at(piece.first, seg_char),
                            bold,
                            italic,
                        );
                        let start_id = id_at(piece.first, pos);
                        paragraphs.push(Paragraph {
                            start_id,
                            style: style_of(start_id),
                            runs: Vec::new(),
                        });
                        seg_byte = byte + 1; // '\n' is one byte
                        seg_char = pos + 1;
                    }
                    pos += 1;
                }
                push_run(
                    &mut paragraphs,
                    text.get(seg_byte..),
                    id_at(piece.first, seg_char),
                    bold,
                    italic,
                );
            }
        }
    }
    (
        TextView {
            pos_x: root.pos_x,
            pos_y: root.pos_y,
            width: root.width,
            paragraphs,
        },
        ordered.unresolved,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rm::blocks::TextValue;

    fn style(code: u8, f2: Option<u8>, f3: Option<u32>) -> TextStyle {
        TextStyle {
            char_id: CrdtId::NULL,
            ts: CrdtId::NULL,
            style: code,
            f2,
            f3,
        }
    }

    #[test]
    fn style_codes_map_to_the_contract_styles() {
        use ParagraphStyle::*;
        let cases = [
            (style(0, None, None), Body),
            (style(1, None, None), Body),
            (style(2, None, None), Title),
            (style(3, Some(2), Some(3)), Heading),
            (style(3, None, None), Subheading),
            (style(4, None, None), Bullet { level: 0 }),
            (style(5, None, None), Bullet { level: 1 }),
            (style(5, None, Some(0x22)), Bullet { level: 2 }),
            (
                style(6, None, None),
                Checkbox {
                    level: 0,
                    checked: false,
                },
            ),
            (
                style(7, None, Some(1)),
                Checkbox {
                    level: 1,
                    checked: true,
                },
            ),
            (style(10, None, None), Numbered { level: 0 }),
            (style(11, None, None), Numbered { level: 1 }),
            (style(11, None, Some(0x21)), Numbered { level: 1 }),
            (style(9, None, None), Other(9)),
        ];
        for (s, want) in cases {
            assert_eq!(
                paragraph_style(Some(&s)),
                want,
                "code {} f2 {:?} f3 {:?}",
                s.style,
                s.f2,
                s.f3
            );
        }
        assert_eq!(
            paragraph_style(None),
            Body,
            "a paragraph without a style entry is body text"
        );
        assert_eq!(
            paragraph_style(Some(&style(5, None, Some(0x2000)))),
            Bullet { level: u8::MAX },
            "levels saturate"
        );
    }

    #[test]
    fn the_latest_style_write_wins_whatever_the_order() {
        let at = CrdtId {
            author: 1,
            counter: 30,
        };
        let older = TextStyle {
            char_id: at,
            ts: CrdtId {
                author: 2,
                counter: 40,
            },
            style: 4,
            f2: None,
            f3: None,
        };
        let newer = TextStyle {
            char_id: at,
            ts: CrdtId {
                author: 1,
                counter: 41,
            },
            style: 10,
            f2: None,
            f3: None,
        };
        for list in [vec![older, newer], vec![newer, older]] {
            assert_eq!(latest_styles(&list).get(&at).map(|s| s.style), Some(10));
        }
    }

    #[test]
    fn runs_are_counted_and_sliced_by_character() {
        let item = |value: TextValue, deleted_length: u32| TextItem {
            id: CrdtId {
                author: 1,
                counter: 1,
            },
            left: CrdtId::NULL,
            right: CrdtId::NULL,
            deleted_length,
            value,
        };
        assert_eq!(
            span(&item(TextValue::Text("héllo".to_owned()), 0)),
            5,
            "characters, not bytes"
        );
        assert_eq!(
            span(&item(TextValue::Text(String::new()), 0)),
            1,
            "an empty live item still holds its id"
        );
        assert_eq!(span(&item(TextValue::Format(1), 0)), 1);
        assert_eq!(span(&item(TextValue::Text(String::new()), 7)), 7);
        assert_eq!(char_range("héllo", 1, 3), "éll");
        assert_eq!(
            char_range("héllo", 4, 9),
            "o",
            "a range past the end stops at the end"
        );
        assert_eq!(char_range("héllo", 9, 1), "");
        assert_eq!(char_range("héllo", 2, 0), "");
    }
}
