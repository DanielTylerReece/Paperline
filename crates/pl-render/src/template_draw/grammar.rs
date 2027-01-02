// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline's own grammar of built-in template names (spec §8.8, §20 #20): an orientation, a
//! family and a size word, or one of six fixed forms with no size word, in portrait only (G50).
//! Names are interchange keys (the value a `.content` stores), so Paperline recognises them by
//! this pattern and draws its own look-alike; the tablet's template files and names list are
//! never read. Every spacing is Paperline's choice.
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

/// A parsed built-in name; each pattern carries its spacing in page units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Family {
    /// No drawing.
    Blank,
    /// Ruled lines.
    Lines(f64),
    /// A full-page grid.
    Grid(f64),
    /// A grid inside a margin frame.
    GridMargin(f64),
    /// A dot grid.
    Dots(f64),
    /// A fixed form, drawn by `forms` from its own numbers (G50).
    Form(Form),
}

/// The fixed forms (G50): built-in names with no size word, each drawn by `forms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    /// Boxes beside ruled lines.
    Checklist,
    /// A cue column, a note area and a summary band.
    Cornell,
    /// A heading band above ruled lines.
    LinedHeading,
    /// Legal ruling with a left margin rule.
    UsLegal,
    /// Small dots below a blank top band.
    DotsBottom,
    /// A header band above hour rows.
    Day,
}

/// The name that draws nothing.
const BLANK: &str = "Blank";
/// Portrait, then landscape.
const ORIENTS: [&str; 2] = ["P ", "LS "];
/// The word sizes: every spelling with its size index (`med` and `medium` are one size).
const WORDS: &[(&str, usize)] = &[("small", 0), ("medium", 1), ("med", 1), ("large", 2)];
/// The dot sizes.
const LETTERS: &[(&str, usize)] = &[("S", 0), ("M", 1), ("L", 2)];
/// The fixed forms by the rest of their name, in names-list order. No source says the tablet has
/// a landscape form of any of them, so only the portrait name (`P ` and this) is recognised.
const FORMS: [(&str, Form); 6] = [
    ("Checklist", Form::Checklist),
    ("Cornell", Form::Cornell),
    ("Lined heading", Form::LinedHeading),
    ("US Legal", Form::UsLegal),
    ("Dots S bottom", Form::DotsBottom),
    ("Day", Form::Day),
];
/// The orientation the fixed forms have.
const PORTRAIT: &str = "P ";

/// One family of the grammar.
struct Row {
    /// The family word and its trailing space.
    prefix: &'static str,
    /// The pattern for a spacing.
    family: fn(f64) -> Family,
    /// Every accepted size spelling.
    sizes: &'static [(&'static str, usize)],
    /// The names list's spelling of each size, small to large (read by the test that checks
    /// [`NAMES`] against the tables).
    #[cfg(test)]
    canonical: [&'static str; 3],
    /// Spacing in page units, small to large.
    spacing: [f64; 3],
}

/// The families, in names-list order. Matching needs the whole rest of the name to be a size
/// word, so "Grid margin small" never matches the "Grid " row ("margin small" is no size).
const ROWS: [Row; 4] = [
    Row {
        prefix: "Lines ",
        family: Family::Lines,
        sizes: WORDS,
        #[cfg(test)]
        canonical: ["small", "medium", "large"],
        spacing: [52.0, 70.0, 90.0],
    },
    Row {
        prefix: "Grid ",
        family: Family::Grid,
        sizes: WORDS,
        #[cfg(test)]
        canonical: ["small", "medium", "large"],
        spacing: [44.0, 60.0, 80.0],
    },
    Row {
        prefix: "Grid margin ",
        family: Family::GridMargin,
        sizes: WORDS,
        #[cfg(test)]
        canonical: ["small", "med", "large"],
        spacing: [44.0, 60.0, 80.0],
    },
    Row {
        prefix: "Dots ",
        family: Family::Dots,
        sizes: LETTERS,
        #[cfg(test)]
        canonical: ["S", "M", "L"],
        spacing: [44.0, 60.0, 80.0],
    },
];

/// The canonical names: `Blank`, then for each orientation its family × size names in [`ROWS`]
/// order followed by its fixed forms in [`FORMS`] order (portrait only). Kept as literals so
/// `template_names` can hand out a `'static` slice; a test checks them against [`expansion`],
/// which builds the same list from the tables above.
pub(crate) static NAMES: [&str; 31] = [
    "Blank",
    "P Lines small",
    "P Lines medium",
    "P Lines large",
    "P Grid small",
    "P Grid medium",
    "P Grid large",
    "P Grid margin small",
    "P Grid margin med",
    "P Grid margin large",
    "P Dots S",
    "P Dots M",
    "P Dots L",
    "P Checklist",
    "P Cornell",
    "P Lined heading",
    "P US Legal",
    "P Dots S bottom",
    "P Day",
    "LS Lines small",
    "LS Lines medium",
    "LS Lines large",
    "LS Grid small",
    "LS Grid medium",
    "LS Grid large",
    "LS Grid margin small",
    "LS Grid margin med",
    "LS Grid margin large",
    "LS Dots S",
    "LS Dots M",
    "LS Dots L",
];

/// Parses a name of the grammar, exactly and case-sensitively; `None` for anything else.
pub(crate) fn parse(name: &str) -> Option<Family> {
    if name == BLANK {
        return Some(Family::Blank);
    }
    if let Some(form) = name
        .strip_prefix(PORTRAIT)
        .and_then(|rest| FORMS.iter().find(|(stem, _)| *stem == rest))
    {
        return Some(Family::Form(form.1));
    }
    let rest = ORIENTS.iter().find_map(|o| name.strip_prefix(o))?;
    ROWS.iter().find_map(|row| {
        let word = rest.strip_prefix(row.prefix)?;
        let &(_, size) = row.sizes.iter().find(|(w, _)| *w == word)?;
        row.spacing.get(size).map(|&s| (row.family)(s))
    })
}

/// The canonical names, in `template_names` order, built from the grammar tables.
#[cfg(test)]
pub(crate) fn expansion() -> Vec<String> {
    let mut names = vec![BLANK.to_owned()];
    for orient in ORIENTS {
        for row in &ROWS {
            for size in row.canonical {
                names.push(format!("{orient}{}{size}", row.prefix));
            }
        }
        if orient == PORTRAIT {
            names.extend(FORMS.iter().map(|(stem, _)| format!("{orient}{stem}")));
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_size_word_maps_to_its_spacing() {
        use Family::*;
        for (name, want) in [
            ("Blank", Blank),
            ("P Lines small", Lines(52.0)),
            ("LS Lines medium", Lines(70.0)),
            ("P Lines med", Lines(70.0)),
            ("LS Lines large", Lines(90.0)),
            ("P Grid small", Grid(44.0)),
            ("LS Grid med", Grid(60.0)),
            ("P Grid medium", Grid(60.0)),
            ("P Grid large", Grid(80.0)),
            ("LS Grid margin small", GridMargin(44.0)),
            ("P Grid margin medium", GridMargin(60.0)),
            ("P Grid margin med", GridMargin(60.0)),
            ("LS Grid margin large", GridMargin(80.0)),
            ("P Dots S", Dots(44.0)),
            ("LS Dots M", Dots(60.0)),
            ("P Dots L", Dots(80.0)),
            ("P Checklist", Form(super::Form::Checklist)),
            ("P Cornell", Form(super::Form::Cornell)),
            ("P Lined heading", Form(super::Form::LinedHeading)),
            ("P US Legal", Form(super::Form::UsLegal)),
            ("P Dots S bottom", Form(super::Form::DotsBottom)),
            ("P Day", Form(super::Form::Day)),
        ] {
            assert_eq!(parse(name), Some(want), "{name:?}");
        }
    }

    #[test]
    fn anything_off_the_grammar_is_refused() {
        for name in [
            "P Lines small ",
            " P Lines small",
            "P  Lines small",
            "PLines small",
            "L Lines small",
            "p Lines small",
            "P Lines Small",
            "P Lines S",
            "P Dots s",
            "P Dots small",
            "P Dots ",
            "P Grid margin",
            "P Grid margin S",
            "P Grid margin small extra",
            "P Grid  small",
            "P Blank",
            "LS Blank",
            "Blank ",
            "blank",
            "P Lines medium\0",
            "P Lines médium",
            // The fixed forms: portrait only, exact, no size word.
            "LS Checklist",
            "LS Day",
            "Checklist",
            "P checklist",
            "P Checklist ",
            "P  Cornell",
            "P US legal",
            "P Lined Heading",
            "P Dots M bottom",
            "P Dots S bottom large",
            "P Day small",
            "P Dots bottom",
        ] {
            assert_eq!(parse(name), None, "{name:?}");
        }
    }

    #[test]
    fn the_expansion_has_one_spelling_per_size() {
        let names = expansion();
        assert_eq!(names.len(), 31);
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 31, "no duplicates");
        assert!(
            !names
                .iter()
                .any(|n| n.ends_with(" med") && !n.contains("Grid margin"))
        );
        assert!(!names.iter().any(|n| n.contains("Grid margin medium")));
    }
}
