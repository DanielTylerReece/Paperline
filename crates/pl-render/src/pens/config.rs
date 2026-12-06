// SPDX-License-Identifier: AGPL-3.0-or-later
//! `pen-models.toml`: the versioned pen parameters (spec §8.5). Task C5.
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

use serde::{Deserialize, Serialize};

/// The bundled file.
pub(crate) const BUILTIN: &str = include_str!("../../pen-models.toml");

/// The SPDX line and standard comment every written pen file starts with (the bundled file's
/// first four lines; a test keeps them equal).
const HEADER: &str = "# SPDX-License-Identifier: AGPL-3.0-or-later
# Paperline pen models (spec §8.5), loaded by PenRegistry. Starting values are rmc's per-tool model
# (MIT; research note R4 §2.2); the calibration fit (Task C11b) rewrites them. `version` rises with
# every change so thumbnails and meshes cached with older values are rebuilt.
";

/// Every tool id the tablet draws with a pen (spec §8.5 table; 9, 10, 11, 19, 20 and 22 are not
/// pens). A pen file must give each one a model, or the strokes of that tool would vanish.
pub(crate) const PEN_TOOLS: [u32; 18] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 13, 14, 15, 16, 17, 18, 21, 23,
];

/// Every pen's parameters; field names are the file's table and key names.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PenConfig {
    pub(crate) version: u32,
    pub(crate) min_width: f32,
    pub(crate) ballpoint: Ballpoint,
    pub(crate) fineliner: Fineliner,
    pub(crate) marker: Smoothed,
    pub(crate) pencil: Pencil,
    pub(crate) mechanical_pencil: Mechanical,
    pub(crate) paintbrush: Paintbrush,
    pub(crate) calligraphy: Smoothed,
    pub(crate) highlighter: Flat,
    pub(crate) shader: Flat,
    pub(crate) eraser: Fineliner,
    pub(crate) erase_area: Tools,
}

/// Ballpoint: width from pressure, width and speed; grey from pressure and speed.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ballpoint {
    pub(crate) tools: Vec<u32>,
    pub(crate) w0: f32,
    pub(crate) w_pressure: f32,
    pub(crate) w_width: f32,
    pub(crate) w_speed: f32,
    pub(crate) i0: f32,
    pub(crate) i_pressure: f32,
    pub(crate) i_speed: f32,
    pub(crate) grey_cap: f32,
}

/// Fineliner and eraser: a constant `k × thickness_scale`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Fineliner {
    pub(crate) tools: Vec<u32>,
    pub(crate) k: f32,
}

/// Marker and calligraphy: `a·(… − tilt·t) + smooth·last`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Smoothed {
    pub(crate) tools: Vec<u32>,
    pub(crate) a: f32,
    pub(crate) tilt: f32,
    pub(crate) smooth: f32,
}

/// Pencil: width from pressure, width, tilt and speed, capped; opacity from pressure and speed.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pencil {
    pub(crate) tools: Vec<u32>,
    pub(crate) a: f32,
    pub(crate) base_k: f32,
    pub(crate) pressure: f32,
    pub(crate) tilt: f32,
    pub(crate) tilt_exp: f32,
    pub(crate) speed: f32,
    pub(crate) cap: f32,
    pub(crate) o_pressure: f32,
    pub(crate) o_speed: f32,
    pub(crate) o_offset: f32,
    pub(crate) grain: f32,
}

/// Mechanical pencil: width `thickness_scale²`, fixed opacity and grain.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mechanical {
    pub(crate) tools: Vec<u32>,
    pub(crate) opacity: f32,
    pub(crate) grain: f32,
}

/// Paintbrush: width from pressure, width, tilt and speed; lightness from pressure and speed.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Paintbrush {
    pub(crate) tools: Vec<u32>,
    pub(crate) a: f32,
    pub(crate) pressure: f32,
    pub(crate) tilt: f32,
    pub(crate) speed: f32,
    pub(crate) l_exp: f32,
    pub(crate) l_speed: f32,
    pub(crate) l_gain: f32,
    pub(crate) grain: f32,
}

/// Highlighter and shader: fixed width and opacity.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Flat {
    pub(crate) tools: Vec<u32>,
    pub(crate) width: f32,
    pub(crate) opacity: f32,
}

/// Erase area: only its tool ids.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tools {
    pub(crate) tools: Vec<u32>,
}

impl PenConfig {
    /// Parses and validates: version ≥ 1, every number finite, widths and `min_width` > 0,
    /// opacities and grains in 0..=1, no tool id used by two pens, and every id of [`PEN_TOOLS`]
    /// used by one pen (a file that leaves a tablet tool without a model is refused, like any
    /// other bad pen file, rather than silently dropping that tool's strokes). Errors name the field
    /// or tool (and, for a file that does not parse, the line); they never quote a string value
    /// from the file.
    pub(crate) fn parse(s: &str) -> Result<PenConfig, String> {
        let cfg: PenConfig = toml::from_str(s).map_err(|e| describe(s, &e))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// The file's text: [`HEADER`] (the SPDX line and the file's standard comment), then every
    /// value in the struct's order, each pen as its own table (Task C11b writes calibrated files
    /// with it). For the bundled values it reproduces the bundled file byte for byte, so a
    /// calibration's diff shows only the values it changed. `f32` values are written in their
    /// shortest exact form and read back to the same `f32`. Serialising these plain structs
    /// cannot fail; if it ever did, the result is empty, which [`PenConfig::parse`] refuses.
    pub(crate) fn to_toml(&self) -> String {
        match toml::to_string(self) {
            Ok(body) => format!("{HEADER}{body}"),
            Err(e) => {
                tracing::error!(error = %e, "pen parameters could not be written as TOML");
                String::new()
            }
        }
    }

    /// `(tool, pen name)` for every tool id, in file order, for validation.
    pub(crate) fn tool_table(&self) -> Vec<(u32, &'static str)> {
        let pens: [(&'static str, &[u32]); 11] = [
            ("ballpoint", &self.ballpoint.tools),
            ("fineliner", &self.fineliner.tools),
            ("marker", &self.marker.tools),
            ("pencil", &self.pencil.tools),
            ("mechanical_pencil", &self.mechanical_pencil.tools),
            ("paintbrush", &self.paintbrush.tools),
            ("calligraphy", &self.calligraphy.tools),
            ("highlighter", &self.highlighter.tools),
            ("shader", &self.shader.tools),
            ("eraser", &self.eraser.tools),
            ("erase_area", &self.erase_area.tools),
        ];
        pens.iter()
            .flat_map(|&(name, tools)| tools.iter().map(move |&t| (t, name)))
            .collect()
    }

    fn validate(&self) -> Result<(), String> {
        if self.version < 1 {
            return Err(String::from("version must be at least 1"));
        }
        for (name, value, rule) in self.numbers() {
            if !value.is_finite() {
                return Err(format!("{name} is not finite"));
            }
            match rule {
                Rule::Positive if value <= 0.0 => {
                    return Err(format!("{name} must be greater than 0"));
                }
                Rule::Unit if !(0.0..=1.0).contains(&value) => {
                    return Err(format!("{name} must be between 0 and 1"));
                }
                _ => {}
            }
        }
        // A stable sort keeps file order among equal ids, so the message names the pens in order.
        let mut table = self.tool_table();
        table.sort_by_key(|&(tool, _)| tool);
        for pair in table.windows(2) {
            if let [(tool, a), (other, b)] = pair
                && tool == other
            {
                return Err(format!("tool {tool} is used by {a} and {b}"));
            }
        }
        for tool in PEN_TOOLS {
            if table.binary_search_by_key(&tool, |&(t, _)| t).is_err() {
                return Err(format!("tool {tool} has no pen"));
            }
        }
        Ok(())
    }

    /// Every number with its name in the file and the rule it must meet.
    fn numbers(&self) -> [(&'static str, f32, Rule); 42] {
        use Rule::{Any, Positive, Unit};
        let (b, q, m, p) = (
            &self.ballpoint,
            &self.pencil,
            &self.mechanical_pencil,
            &self.paintbrush,
        );
        [
            ("min_width", self.min_width, Positive),
            ("ballpoint.w0", b.w0, Any),
            ("ballpoint.w_pressure", b.w_pressure, Any),
            ("ballpoint.w_width", b.w_width, Any),
            ("ballpoint.w_speed", b.w_speed, Any),
            ("ballpoint.i0", b.i0, Any),
            ("ballpoint.i_pressure", b.i_pressure, Any),
            ("ballpoint.i_speed", b.i_speed, Any),
            ("ballpoint.grey_cap", b.grey_cap, Any),
            ("fineliner.k", self.fineliner.k, Positive),
            ("marker.a", self.marker.a, Any),
            ("marker.tilt", self.marker.tilt, Any),
            ("marker.smooth", self.marker.smooth, Any),
            ("pencil.a", q.a, Any),
            ("pencil.base_k", q.base_k, Any),
            ("pencil.pressure", q.pressure, Any),
            ("pencil.tilt", q.tilt, Any),
            ("pencil.tilt_exp", q.tilt_exp, Any),
            ("pencil.speed", q.speed, Any),
            ("pencil.cap", q.cap, Positive),
            ("pencil.o_pressure", q.o_pressure, Any),
            ("pencil.o_speed", q.o_speed, Any),
            ("pencil.o_offset", q.o_offset, Any),
            ("pencil.grain", q.grain, Unit),
            ("mechanical_pencil.opacity", m.opacity, Unit),
            ("mechanical_pencil.grain", m.grain, Unit),
            ("paintbrush.a", p.a, Any),
            ("paintbrush.pressure", p.pressure, Any),
            ("paintbrush.tilt", p.tilt, Any),
            ("paintbrush.speed", p.speed, Any),
            ("paintbrush.l_exp", p.l_exp, Any),
            ("paintbrush.l_speed", p.l_speed, Any),
            ("paintbrush.l_gain", p.l_gain, Any),
            ("paintbrush.grain", p.grain, Unit),
            ("calligraphy.a", self.calligraphy.a, Any),
            ("calligraphy.tilt", self.calligraphy.tilt, Any),
            ("calligraphy.smooth", self.calligraphy.smooth, Any),
            ("highlighter.width", self.highlighter.width, Positive),
            ("highlighter.opacity", self.highlighter.opacity, Unit),
            ("shader.width", self.shader.width, Positive),
            ("shader.opacity", self.shader.opacity, Unit),
            ("eraser.k", self.eraser.k, Positive),
        ]
    }

    /// The bundled values as a Rust literal: [`crate::pens::PenRegistry::builtin`] falls back to
    /// them if [`BUILTIN`] ever fails to parse. A test keeps the two equal.
    pub(crate) fn fallback() -> PenConfig {
        PenConfig {
            version: 1,
            min_width: 0.5,
            ballpoint: Ballpoint {
                tools: vec![2, 15],
                w0: 0.5,
                w_pressure: 1.0,
                w_width: 1.0,
                w_speed: -0.5,
                i0: 0.5,
                i_pressure: 1.2,
                i_speed: -0.1,
                grey_cap: 60.0,
            },
            fineliner: Fineliner {
                tools: vec![4, 17],
                k: 1.8,
            },
            marker: Smoothed {
                tools: vec![3, 16],
                a: 0.9,
                tilt: 0.4,
                smooth: 0.1,
            },
            pencil: Pencil {
                tools: vec![1, 14],
                a: 0.7,
                base_k: 0.8,
                pressure: 0.5,
                tilt: 0.25,
                tilt_exp: 1.8,
                speed: 0.6,
                cap: 10.0,
                o_pressure: 1.0,
                o_speed: -0.1,
                o_offset: -0.1,
                grain: 0.6,
            },
            mechanical_pencil: Mechanical {
                tools: vec![7, 13],
                opacity: 0.7,
                grain: 0.25,
            },
            paintbrush: Paintbrush {
                tools: vec![0, 12],
                a: 0.7,
                pressure: 1.4,
                tilt: 0.5,
                speed: 1.0,
                l_exp: 1.5,
                l_speed: 0.2,
                l_gain: 1.5,
                grain: 0.4,
            },
            calligraphy: Smoothed {
                tools: vec![21],
                a: 0.9,
                tilt: 0.3,
                smooth: 0.1,
            },
            highlighter: Flat {
                tools: vec![5, 18],
                width: 15.0,
                opacity: 0.3,
            },
            shader: Flat {
                tools: vec![23],
                width: 12.0,
                opacity: 0.1,
            },
            eraser: Fineliner {
                tools: vec![6],
                k: 2.0,
            },
            erase_area: Tools { tools: vec![8] },
        }
    }
}

/// What a number in the file must be, beyond finite.
#[derive(Clone, Copy)]
enum Rule {
    Any,
    /// Widths and width factors: greater than 0.
    Positive,
    /// Opacities and grains: 0..=1.
    Unit,
}

/// toml's message for a file that does not parse (never its `Display`, which prints the offending
/// line), with the line number and with string values left out.
fn describe(s: &str, e: &toml::de::Error) -> String {
    let message = without_strings(e.message());
    match e.span().and_then(|span| s.as_bytes().get(..span.start)) {
        Some(before) => format!(
            "line {}: {message}",
            before.iter().filter(|&&c| c == b'\n').count() + 1
        ),
        None => message,
    }
}

/// `message` with every double-quoted run replaced by `"…"`: serde quotes the string values it
/// rejects (`invalid type: string "…", expected f32`), and an error carries field names only.
fn without_strings(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut chars = message.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '"' {
            loop {
                match chars.next() {
                    None => break,
                    Some('\\') => {
                        chars.next();
                    }
                    Some('"') => {
                        out.push_str("…\"");
                        break;
                    }
                    Some(_) => {}
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_file_parses_and_maps_every_spec_tool_once() {
        let c = PenConfig::parse(BUILTIN).unwrap();
        assert_eq!(c.version, 1);
        let mut tools: Vec<u32> = c.tool_table().into_iter().map(|(t, _)| t).collect();
        tools.sort_unstable();
        assert_eq!(
            tools,
            vec![
                0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 13, 14, 15, 16, 17, 18, 21, 23
            ]
        );
    }

    #[test]
    fn bad_files_are_rejected_with_the_reason() {
        let dup = BUILTIN.replace("tools = [4, 17]", "tools = [4, 15]");
        assert!(PenConfig::parse(&dup).unwrap_err().contains("tool 15"));
        let unknown = BUILTIN.replace("k = 1.8", "k = 1.8\nkk = 2.0");
        assert!(PenConfig::parse(&unknown).unwrap_err().contains("kk"));
        let v0 = BUILTIN.replace("version = 1", "version = 0");
        assert!(PenConfig::parse(&v0).unwrap_err().contains("version"));
        let nan = BUILTIN.replace("w0 = 0.5", "w0 = nan");
        assert!(PenConfig::parse(&nan).unwrap_err().contains("w0"));
        let opacity = BUILTIN.replace("opacity = 0.3", "opacity = 1.5");
        assert!(PenConfig::parse(&opacity).unwrap_err().contains("opacity"));
        assert!(PenConfig::parse("not toml [").is_err());
    }

    #[test]
    fn the_fallback_literal_equals_the_bundled_file() {
        assert_eq!(PenConfig::parse(BUILTIN), Ok(PenConfig::fallback()));
    }

    #[test]
    fn to_toml_writes_the_bundled_file_back_byte_for_byte() {
        assert!(BUILTIN.starts_with(HEADER));
        assert_eq!(PenConfig::fallback().to_toml(), BUILTIN);
    }

    #[test]
    fn to_toml_round_trips_every_value_exactly() {
        let mut c = PenConfig::fallback();
        c.version = 7;
        // Values with no short decimal form, a negative zero, tiny and huge magnitudes.
        c.ballpoint.w0 = 0.1 + 0.2;
        c.ballpoint.w_speed = -0.0;
        c.ballpoint.i_speed = 1.0e-7;
        c.ballpoint.grey_cap = 3.0e7;
        c.highlighter.opacity = 1.0 / 3.0;
        c.pencil.o_offset = -0.123_456_79;
        c.calligraphy.tools = vec![21, 99];
        let text = c.to_toml();
        assert!(
            text.starts_with(HEADER) && text.contains("\nversion = 7\n"),
            "{text}"
        );
        let back = PenConfig::parse(&text).unwrap();
        assert_eq!(back, c);
        assert!(back.ballpoint.w_speed.is_sign_negative());
        assert_eq!(back.to_toml(), text, "stable");
    }

    #[test]
    fn every_rule_names_its_field() {
        let inf = BUILTIN.replace("grey_cap = 60.0", "grey_cap = inf");
        assert_eq!(
            PenConfig::parse(&inf).unwrap_err(),
            "ballpoint.grey_cap is not finite"
        );
        let zero = BUILTIN.replace("min_width = 0.5", "min_width = 0.0");
        assert_eq!(
            PenConfig::parse(&zero).unwrap_err(),
            "min_width must be greater than 0"
        );
        let negative = BUILTIN.replace("k = 2.0", "k = -2.0");
        assert_eq!(
            PenConfig::parse(&negative).unwrap_err(),
            "eraser.k must be greater than 0"
        );
        let cap = BUILTIN.replace("cap = 10.0", "cap = 0.0");
        assert_eq!(
            PenConfig::parse(&cap).unwrap_err(),
            "pencil.cap must be greater than 0"
        );
        let grain = BUILTIN.replace("grain = 0.25", "grain = -0.01");
        assert_eq!(
            PenConfig::parse(&grain).unwrap_err(),
            "mechanical_pencil.grain must be between 0 and 1"
        );
        let same_pen = BUILTIN.replace("tools = [21]", "tools = [21, 21]");
        assert_eq!(
            PenConfig::parse(&same_pen).unwrap_err(),
            "tool 21 is used by calligraphy and calligraphy"
        );
        let missing = BUILTIN.replace("width = 12.0\n", "");
        assert!(PenConfig::parse(&missing).unwrap_err().contains("width"));
    }

    #[test]
    fn every_tablet_pen_tool_needs_a_pen() {
        // An emptied list and a list that swaps a spec id for an unknown one both leave a tool
        // without a model: refused, naming the tool.
        let empty = BUILTIN.replace("tools = [21]", "tools = []");
        assert_eq!(PenConfig::parse(&empty).unwrap_err(), "tool 21 has no pen");
        let moved = BUILTIN.replace("tools = [2, 15]", "tools = [2, 99]");
        assert_eq!(PenConfig::parse(&moved).unwrap_err(), "tool 15 has no pen");
        // Extra ids beyond the spec's are allowed (a future tool can be given a pen).
        let extra = BUILTIN.replace("tools = [21]", "tools = [21, 99]");
        assert!(PenConfig::parse(&extra).is_ok());
        assert_eq!(
            PenConfig::parse(BUILTIN).unwrap().tool_table().len(),
            PEN_TOOLS.len(),
            "the bundled file maps exactly the spec's tools"
        );
    }

    #[test]
    fn a_file_that_does_not_parse_names_the_line_and_never_quotes_a_string_value() {
        let words = BUILTIN.replace("w0 = 0.5", "w0 = \"synthetic private words\"");
        let e = PenConfig::parse(&words).unwrap_err();
        assert!(!e.contains("synthetic private words"), "{e}");
        assert!(e.starts_with("line 10: "), "{e}");
        let e = PenConfig::parse("version = 1\n[x\n").unwrap_err();
        assert!(e.starts_with("line 2: "), "{e}");
    }
}
