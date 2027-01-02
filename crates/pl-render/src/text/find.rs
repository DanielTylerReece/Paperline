// SPDX-License-Identifier: AGPL-3.0-or-later
//! Find helpers for the in-document find (VIEW-15). M1 has no search index, so find scans pages
//! directly. Task C4.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::iter::FusedIterator;

use pl_format::rm::scene::TextView;

/// The pages find visits, in order (spec VIEW-15, "Searching page x of y"): the current page,
/// the pages after it, then from the first page up to the one before it. Made by
/// [`scan_order`]; yields every page exactly once.
#[derive(Debug, Clone)]
pub struct ScanOrder {
    start: u32,
    count: u32,
    emitted: u32,
}

impl Iterator for ScanOrder {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        if self.emitted >= self.count {
            return None;
        }
        // In u64: `start + emitted` can pass `u32::MAX` on a document that long.
        let page = (u64::from(self.start) + u64::from(self.emitted)) % u64::from(self.count);
        self.emitted += 1;
        u32::try_from(page).ok()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = usize::try_from(self.count - self.emitted).unwrap_or(usize::MAX);
        (left, Some(left))
    }
}

impl ExactSizeIterator for ScanOrder {}

impl FusedIterator for ScanOrder {}

/// The pages of a `count`-page document in find order, starting at page `current` (0-based; a
/// page past the end starts at page 0).
pub fn scan_order(current: u32, count: u32) -> ScanOrder {
    ScanOrder {
        start: if current < count { current } else { 0 },
        count,
        emitted: 0,
    }
}

/// One hit of a find in typed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextHit {
    /// Index of the paragraph in [`TextView::paragraphs`].
    pub paragraph: u32,
    /// First character of the hit, counted in the paragraph's runs joined.
    pub start: u32,
    /// Length in characters (the needle's).
    pub len: u32,
}

/// The first `max_hits` hits of `needle` in the typed text of a page, paragraph by paragraph:
/// case-insensitive and non-overlapping, leftmost first, like MuPDF's matcher. Case is folded one
/// character to one character (the first character of its lowercase form), so offsets in the
/// folded text are offsets in the original. A hit never spans two paragraphs; an empty needle finds
/// nothing. The second value is true when the page has more hits than were kept: the search stops
/// at the first hit past the limit, so no more than `max_hits` hits are ever held.
pub fn typed_text_hits(text: &TextView<'_>, needle: &str, max_hits: usize) -> (Vec<TextHit>, bool) {
    let folded = fold(needle);
    let Ok(len) = u32::try_from(folded.chars().count()) else {
        return (Vec::new(), false);
    };
    if len == 0 {
        return (Vec::new(), false);
    }
    let mut hits = Vec::new();
    for (i, p) in text.paragraphs.iter().enumerate() {
        let Ok(paragraph) = u32::try_from(i) else {
            break;
        };
        let chars = p.runs.iter().flat_map(|r| r.text().chars());
        let room = max_hits.saturating_sub(hits.len());
        let (starts, more) = paragraph_hits(chars, &folded, room);
        hits.extend(starts.into_iter().map(|start| TextHit {
            paragraph,
            start,
            len,
        }));
        if more {
            return (hits, true);
        }
    }
    (hits, false)
}

/// One character case-folded: the first character of its lowercase form.
fn fold_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// `s` case-folded character by character.
fn fold(s: &str) -> String {
    s.chars().map(fold_char).collect()
}

/// The character offsets of the first `max` non-overlapping, leftmost-first hits of the already
/// folded, non-empty `needle` in `hay`, and whether there is another one after them. Uses
/// `str::match_indices` (linear time whatever the input) over the folded text and turns its byte
/// offsets into character offsets in one pass.
fn paragraph_hits(hay: impl Iterator<Item = char>, needle: &str, max: usize) -> (Vec<u32>, bool) {
    let folded: String = hay.map(fold_char).collect();
    let mut offsets = Vec::new();
    let (mut at_byte, mut at_char) = (0_usize, 0_usize);
    for (byte, _) in folded.match_indices(needle) {
        if offsets.len() == max {
            return (offsets, true);
        }
        at_char += folded.get(at_byte..byte).map_or(0, |s| s.chars().count());
        at_byte = byte;
        match u32::try_from(at_char) {
            Ok(start) => offsets.push(start),
            Err(_) => break,
        }
    }
    (offsets, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::fixtures::typed_text_page;
    use pl_format::rm::file::RmFile;
    use proptest::prelude::*;

    #[test]
    fn scan_order_starts_at_the_current_page_and_wraps() {
        assert_eq!(scan_order(2, 5).collect::<Vec<_>>(), vec![2, 3, 4, 0, 1]);
        assert_eq!(scan_order(0, 3).collect::<Vec<_>>(), vec![0, 1, 2]);
        assert_eq!(
            scan_order(9, 3).collect::<Vec<_>>(),
            vec![0, 1, 2],
            "out of range starts at 0"
        );
        assert_eq!(scan_order(0, 0).count(), 0);
        assert_eq!(scan_order(1, 2400).count(), 2400);
    }

    #[test]
    fn scan_order_has_an_exact_length_and_never_overflows() {
        let mut order = scan_order(u32::MAX - 1, u32::MAX);
        assert_eq!(order.len(), u32::MAX as usize);
        assert_eq!(order.next(), Some(u32::MAX - 1));
        assert_eq!(order.next(), Some(0), "wraps after the last page");
        assert_eq!(order.next(), Some(1));
        assert_eq!(
            order.size_hint(),
            (u32::MAX as usize - 3, Some(u32::MAX as usize - 3))
        );
        let mut short = scan_order(1, 2);
        assert_eq!(
            (short.next(), short.next(), short.next(), short.next()),
            (Some(1), Some(0), None, None)
        );
        assert_eq!(short.len(), 0);
    }

    #[test]
    fn typed_text_hits_are_case_insensitive_character_offsets() {
        let bytes = typed_text_page(3);
        let file = RmFile::parse(&bytes).unwrap();
        let scene = file.scene().unwrap();
        let text = scene.text().expect("the fixture has typed text");
        let first = text
            .paragraphs
            .iter()
            .position(|p| p.runs.iter().any(|r| r.text().chars().count() >= 6))
            .unwrap();
        let joined: String = text.paragraphs[first]
            .runs
            .iter()
            .map(|r| r.text())
            .collect();
        let needle: String = joined.chars().skip(2).take(4).collect();
        let (hits, more) = typed_text_hits(text, &needle.to_uppercase(), usize::MAX);
        assert!(!more);
        assert!(
            hits.contains(&TextHit {
                paragraph: first as u32,
                start: 2,
                len: 4
            }),
            "{hits:?}"
        );
        assert_eq!(typed_text_hits(text, "", usize::MAX), (Vec::new(), false));
        assert_eq!(
            typed_text_hits(text, "zzzzzzzzzzqqqqq", usize::MAX),
            (Vec::new(), false)
        );
    }

    #[test]
    fn typed_text_hits_stop_at_the_limit_and_say_there_are_more() {
        let bytes = typed_text_page(3);
        let file = RmFile::parse(&bytes).unwrap();
        let scene = file.scene().unwrap();
        let text = scene.text().expect("the fixture has typed text");
        // Every character of a single-letter needle that occurs often enough: "e".
        let (all, more) = typed_text_hits(text, "e", usize::MAX);
        assert!(!more);
        let n = all.len();
        assert!(n >= 3, "the fixture has several e's ({n})");
        let paragraphs: std::collections::BTreeSet<u32> = all.iter().map(|h| h.paragraph).collect();
        assert!(paragraphs.len() >= 2, "hits in more than one paragraph");
        // Cut one short: the first n - 1 hits, across paragraphs, and "more".
        assert_eq!(
            typed_text_hits(text, "e", n - 1),
            (all[..n - 1].to_vec(), true)
        );
        // Positive control: exactly n kept whole, nothing more.
        assert_eq!(typed_text_hits(text, "e", n), (all.clone(), false));
        assert_eq!(typed_text_hits(text, "e", 0), (Vec::new(), true));
    }

    #[test]
    fn hits_do_not_overlap_and_count_characters_not_bytes() {
        let hits =
            |hay: &str, needle: &str| paragraph_hits(hay.chars(), &fold(needle), usize::MAX).0;
        assert_eq!(hits("aaaa", "aa"), vec![0, 2]);
        assert_eq!(hits("aaa", "aa"), vec![0]);
        assert_eq!(hits("éÉé", "É"), vec![0, 1, 2]);
        assert_eq!(
            hits("x\u{130}y", "i"),
            vec![1],
            "İ folds to one character, i"
        );
        assert_eq!(hits("日本語の本", "本"), vec![1, 4]);
        assert_eq!(hits("ab", "abc"), Vec::<u32>::new());
        assert_eq!(hits("", "a"), Vec::<u32>::new());
        // The limit: at most `max` offsets are held, and the next hit says there are more.
        assert_eq!(paragraph_hits("aaaa".chars(), "a", 2), (vec![0, 1], true));
        assert_eq!(
            paragraph_hits("aaaa".chars(), "a", 4),
            (vec![0, 1, 2, 3], false)
        );
        assert_eq!(paragraph_hits("ab".chars(), "a", 0), (Vec::new(), true));
        assert_eq!(paragraph_hits("b".chars(), "a", 0), (Vec::new(), false));
    }

    /// The obvious window scan the brief describes, to check the real search against.
    fn naive(hay: &[char], needle: &[char]) -> Vec<u32> {
        let mut out = Vec::new();
        let mut pos = 0;
        while !needle.is_empty() && pos + needle.len() <= hay.len() {
            if hay[pos..pos + needle.len()] == *needle {
                out.push(pos as u32);
                pos += needle.len();
            } else {
                pos += 1;
            }
        }
        out
    }

    proptest! {
        #[test]
        fn hits_match_a_window_scan(
            hay in proptest::collection::vec(proptest::sample::select(vec!['a', 'A', 'b', 'é', 'É', '\u{130}', 'i', 'ß', ' ']), 0..64),
            needle in proptest::collection::vec(proptest::sample::select(vec!['a', 'A', 'b', 'é', 'İ', 'i', ' ']), 1..4),
        ) {
            let lower = |s: &[char]| s.iter().map(|&c| c.to_lowercase().next().unwrap()).collect::<Vec<char>>();
            let needle_s: String = needle.iter().collect();
            let want = naive(&lower(&hay), &lower(&needle));
            prop_assert_eq!(paragraph_hits(hay.iter().copied(), &fold(&needle_s), usize::MAX).0, want.clone());
            // Cut at every length: a prefix of the full list, and "more" exactly when cut short.
            for max in 0..=want.len() {
                let (kept, more) = paragraph_hits(hay.iter().copied(), &fold(&needle_s), max);
                prop_assert_eq!(&kept[..], &want[..max]);
                prop_assert_eq!(more, max < want.len());
            }
        }
    }
}
