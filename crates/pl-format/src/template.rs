// SPDX-License-Identifier: AGPL-3.0-or-later
//! Methods templates (`.template` JSON, formatVersion 1; R3 §5.2; spec §8.8, TPL-01) and their
//! sandboxed evaluation into drawing primitives in template space (origin top left, page
//! pixels). Rules and limits are in Task A7's tables; inferred behaviour is marked [I].
//!
//! Templates are untrusted input. Parsing is bounded by the 1 MiB input limit: every
//! structure built is proportional to the JSON actually present, never to a count it claims,
//! and the measured peak while parsing a 1 MiB template is 44 to 48 times its size, mostly
//! serde_json's `Value` tree. Names are resolved to slot indices while parsing, so evaluation
//! never hashes or compares a name. Evaluation is bounded by `MAX_STEPS` (item copies, path
//! tokens and expression instructions, so nested repeats that draw nothing still stop),
//! `MAX_PRIMS` and `MAX_TEXT_BYTES`; recursion by `MAX_ITEM_DEPTH` and the expression limits.

mod expr;

use crate::ids::FormatError;
use expr::Expr;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Largest `.template` parsed.
pub(crate) const MAX_TEMPLATE_BYTES: usize = 1 << 20;
/// Most primitives one evaluation may produce.
pub(crate) const MAX_PRIMS: usize = 100_000;
/// Most copies one item's repeat may produce.
pub(crate) const MAX_REPEAT: u32 = 10_000;
/// Deepest item nesting.
pub(crate) const MAX_ITEM_DEPTH: usize = 16;
/// Most constants.
pub(crate) const MAX_CONSTANTS: usize = 1024;
/// Most work one evaluation may do: one step per item visit, repeat copy and path token, one
/// per literal and one per expression instruction run. A template that reaches `MAX_PRIMS`
/// with short expressions uses under a tenth of it.
pub(crate) const MAX_STEPS: u64 = 10_000_000;
/// Most text bytes one evaluation may produce (summed over its `Text` primitives).
pub(crate) const MAX_TEXT_BYTES: usize = 1 << 20;
/// Opaque black, `0xRRGGBBAA`.
const BLACK: u32 = 0x0000_00ff;

/// Drawing inputs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TemplateEnv {
    /// `templateWidth`.
    pub template_width: f64,
    /// `templateHeight`.
    pub template_height: f64,
    /// `parentWidth`.
    pub parent_width: f64,
}

/// One drawing primitive in template space.
#[derive(Debug, Clone, PartialEq)]
pub enum TemplatePrim {
    /// A straight line.
    Line {
        /// Start x.
        x0: f64,
        /// Start y.
        y0: f64,
        /// End x.
        x1: f64,
        /// End y.
        y1: f64,
        /// Stroke width.
        width: f64,
        /// Colour `0xRRGGBBAA`.
        rgba: u32,
    },
    /// A rectangle (built-in approximations, C8).
    Rect {
        /// Left.
        x: f64,
        /// Top.
        y: f64,
        /// Width.
        w: f64,
        /// Height.
        h: f64,
        /// Outline width and colour.
        stroke: Option<(f64, u32)>,
        /// Fill colour.
        fill: Option<u32>,
    },
    /// A circle (built-in approximations, C8).
    Circle {
        /// Centre x.
        cx: f64,
        /// Centre y.
        cy: f64,
        /// Radius.
        r: f64,
        /// Outline width and colour.
        stroke: Option<(f64, u32)>,
        /// Fill colour.
        fill: Option<u32>,
    },
    /// A text label.
    Text {
        /// Anchor x.
        x: f64,
        /// Anchor y.
        y: f64,
        /// Font size in pixels.
        size: f64,
        /// The text.
        text: String,
        /// Colour `0xRRGGBBAA`.
        rgba: u32,
    },
}

/// A number or an expression (resolved to slots).
enum Num {
    Lit(f64),
    Expr(Expr),
}

enum Repeat {
    Count(Num),
    ToEnd,
}

enum PathTok {
    Move,
    Line,
    Close,
    Coord(Num),
    Other,
}

enum Kind {
    Group(Vec<Item>),
    Path {
        data: Vec<PathTok>,
        width: Num,
    },
    Text {
        text: String,
        size: Num,
        x: Num,
        y: Num,
    },
}

struct Item {
    kind: Kind,
    visible: Option<Num>,
    bbox: [Num; 4],
    rows: Option<Repeat>,
    columns: Option<Repeat>,
}

/// A parsed Methods template.
pub struct Template {
    /// In file order; constant `i` evaluates into slot `BUILTINS.len() + i`.
    constants: Vec<Num>,
    items: Vec<Item>,
}

/// The built-in names, in slot order; the constants' slots follow them.
const BUILTINS: [&str; 3] = ["templateWidth", "templateHeight", "parentWidth"];
/// The format's own path commands (R3 §5.2): always commands, whatever the constants.
const FORMAT_COMMANDS: &str = "MLZ";
/// The other SVG path command letters. One of these in path `data` is a command (it ends the
/// path) unless a constant has that name, which makes it a coordinate [I]; any other one-letter
/// string is a coordinate expression.
const OTHER_SVG_COMMANDS: &str = "mlHhVvCcSsQqTtAaz";

/// The slot each name resolves to while parsing: the built-ins, then the constants read so far
/// (a later constant with the same name takes the name over, as it did at evaluation).
type Scope = HashMap<String, usize>;

fn tpl(msg: &str) -> FormatError {
    FormatError::Template(msg.to_owned())
}

fn num(v: &Value, scope: &Scope) -> Result<Num, FormatError> {
    match v {
        Value::Number(n) => n
            .as_f64()
            .filter(|f| f.is_finite())
            .map(Num::Lit)
            .ok_or_else(|| tpl("not a number or expression")),
        Value::String(s) => {
            let mut e = expr::parse(s)?;
            e.resolve(|name| scope.get(name).copied());
            Ok(Num::Expr(e))
        }
        _ => Err(tpl("not a number or expression")),
    }
}

fn num_or(
    o: &Map<String, Value>,
    key: &str,
    default: f64,
    scope: &Scope,
) -> Result<Num, FormatError> {
    o.get(key).map_or(Ok(Num::Lit(default)), |v| num(v, scope))
}

fn repeat(v: Option<&Value>, to_end: &str, scope: &Scope) -> Result<Option<Repeat>, FormatError> {
    match v {
        None => Ok(None),
        Some(Value::String(s)) if s == to_end => Ok(Some(Repeat::ToEnd)),
        Some(other) => Ok(Some(Repeat::Count(num(other, scope)?))),
    }
}

fn path_data(v: Option<&Value>, scope: &Scope) -> Result<Vec<PathTok>, FormatError> {
    let Some(list) = v.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let command = |s: &str| {
        s.len() == 1
            && (FORMAT_COMMANDS.contains(s)
                || (OTHER_SVG_COMMANDS.contains(s) && !scope.contains_key(s)))
    };
    list.iter()
        .map(|t| match t {
            Value::String(s) if command(s) => Ok(match s.as_str() {
                "M" => PathTok::Move,
                "L" => PathTok::Line,
                "Z" => PathTok::Close,
                _ => PathTok::Other,
            }),
            other => num(other, scope).map(PathTok::Coord),
        })
        .collect()
}

fn items(v: Option<&Value>, depth: usize, scope: &Scope) -> Result<Vec<Item>, FormatError> {
    if depth > MAX_ITEM_DEPTH {
        return Err(tpl("items nested too deep"));
    }
    let Some(v) = v else { return Ok(Vec::new()) };
    let Some(list) = v.as_array() else {
        return Err(tpl("items is not a list"));
    };
    let num_or = |o: &Map<String, Value>, key: &str, default: f64| num_or(o, key, default, scope);
    // Grown per kept item, not sized by `list.len()`: skipped entries must cost nothing.
    let mut out = Vec::new();
    for entry in list {
        let Some(o) = entry.as_object() else {
            return Err(tpl("item is not an object"));
        };
        let kind = match o.get("type").and_then(Value::as_str) {
            Some("group") => Kind::Group(items(o.get("children"), depth + 1, scope)?),
            Some("path") => Kind::Path {
                data: path_data(o.get("data"), scope)?,
                width: num_or(o, "strokeWidth", 1.0)?,
            },
            Some("text") => {
                let position = o.get("position").and_then(Value::as_object);
                let at = |key: &str| position.map_or(Ok(Num::Lit(0.0)), |p| num_or(p, key, 0.0));
                Kind::Text {
                    text: o
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    size: num_or(o, "fontSize", 32.0)?,
                    x: at("x")?,
                    y: at("y")?,
                }
            }
            _ => continue, // unknown item types are skipped [I]
        };
        let bbox = o.get("boundingBox").and_then(Value::as_object);
        let corner = |key: &str| bbox.map_or(Ok(Num::Lit(0.0)), |b| num_or(b, key, 0.0));
        let rep = o.get("repeat").and_then(Value::as_object);
        out.push(Item {
            kind,
            visible: o.get("visible").map(|v| num(v, scope)).transpose()?,
            bbox: [
                corner("x")?,
                corner("y")?,
                corner("width")?,
                corner("height")?,
            ],
            rows: repeat(rep.and_then(|r| r.get("rows")), "down", scope)?,
            columns: repeat(rep.and_then(|r| r.get("columns")), "right", scope)?,
        });
    }
    Ok(out)
}

/// One evaluation: the slot values, the expression stack (one allocation, reused by every
/// expression), the page size and what is left of each budget.
struct Ctx {
    slots: Vec<f64>,
    stack: Vec<f64>,
    width: f64,
    height: f64,
    steps: u64,
    text_bytes: usize,
    out: Vec<TemplatePrim>,
}

impl Ctx {
    fn charge(&mut self, steps: u64) -> Result<(), FormatError> {
        self.steps = self
            .steps
            .checked_sub(steps)
            .ok_or_else(|| tpl("template too complex"))?;
        Ok(())
    }

    fn num(&mut self, n: &Num) -> Result<f64, FormatError> {
        match n {
            Num::Lit(v) => {
                self.charge(1)?;
                Ok(*v)
            }
            Num::Expr(e) => {
                self.charge(e.cost())?;
                expr::eval(e, &self.slots, &mut self.stack)
            }
        }
    }

    /// Copies of an item along one axis.
    fn copies(
        &mut self,
        rep: Option<&Repeat>,
        start: f64,
        step: f64,
        end: f64,
    ) -> Result<u32, FormatError> {
        let n = match rep {
            None => return Ok(1),
            Some(Repeat::Count(n)) => self.num(n)?.floor().max(0.0),
            Some(Repeat::ToEnd) if step <= 0.0 || end <= start => 1.0,
            Some(Repeat::ToEnd) => ((end - start) / step).ceil().max(1.0),
        };
        if n > f64::from(MAX_REPEAT) {
            return Err(tpl("repeat too large"));
        }
        // `start`, `step` and `end` are finite (emit checks origins), so `n` is finite, or
        // +infinity from an overflowing quotient, which the check above refused: never NaN.
        Ok(n as u32)
    }

    /// Takes `len` bytes from the text budget; called before the text is copied.
    fn take_text(&mut self, len: usize) -> Result<(), FormatError> {
        match self.text_bytes.checked_add(len) {
            Some(total) if total <= MAX_TEXT_BYTES => {
                self.text_bytes = total;
                Ok(())
            }
            _ => Err(tpl("too much text")),
        }
    }

    fn push(&mut self, p: TemplatePrim) -> Result<(), FormatError> {
        let finite = match &p {
            TemplatePrim::Line {
                x0,
                y0,
                x1,
                y1,
                width,
                ..
            } => [*x0, *y0, *x1, *y1, *width].iter().all(|v| v.is_finite()),
            TemplatePrim::Text { x, y, size, .. } => [*x, *y, *size].iter().all(|v| v.is_finite()),
            TemplatePrim::Rect { x, y, w, h, .. } => [*x, *y, *w, *h].iter().all(|v| v.is_finite()),
            TemplatePrim::Circle { cx, cy, r, .. } => [*cx, *cy, *r].iter().all(|v| v.is_finite()),
        };
        if !finite {
            return Err(tpl("value is not finite"));
        }
        if self.out.len() >= MAX_PRIMS {
            return Err(tpl("too many primitives"));
        }
        self.out.push(p);
        Ok(())
    }
}

/// An origin; it must stay finite, so children and repeats always start from a real point.
fn finite(p: (f64, f64)) -> Result<(f64, f64), FormatError> {
    if p.0.is_finite() && p.1.is_finite() {
        Ok(p)
    } else {
        Err(tpl("value is not finite"))
    }
}

#[allow(clippy::float_cmp)] // `visible` is JavaScript truthiness: exactly 0 hides
fn emit(item: &Item, origin: (f64, f64), cx: &mut Ctx) -> Result<(), FormatError> {
    cx.charge(1)?;
    if let Some(v) = &item.visible
        && cx.num(v)? == 0.0
    {
        return Ok(());
    }
    let [bx, by, bw, bh] = &item.bbox;
    let (x, y, w, h) = (cx.num(bx)?, cx.num(by)?, cx.num(bw)?, cx.num(bh)?);
    let (ox, oy) = finite((origin.0 + x, origin.1 + y))?;
    let (height, width) = (cx.height, cx.width);
    let rows = cx.copies(item.rows.as_ref(), oy, h, height)?;
    let cols = cx.copies(item.columns.as_ref(), ox, w, width)?;
    if rows.saturating_mul(cols) > MAX_REPEAT {
        return Err(tpl("repeat too large"));
    }
    for r in 0..rows {
        for c in 0..cols {
            cx.charge(1)?;
            let at = finite((ox + f64::from(c) * w, oy + f64::from(r) * h))?;
            match &item.kind {
                Kind::Group(children) => {
                    for child in children {
                        emit(child, at, cx)?;
                    }
                }
                Kind::Path { data, width } => {
                    let width = cx.num(width)?;
                    path(data, width, at, cx)?;
                }
                Kind::Text { text, size, x, y } => {
                    let (x, y, size) = (at.0 + cx.num(x)?, at.1 + cx.num(y)?, cx.num(size)?);
                    cx.take_text(text.len())?;
                    cx.push(TemplatePrim::Text {
                        x,
                        y,
                        size,
                        text: text.clone(),
                        rgba: BLACK,
                    })?;
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::float_cmp)] // `Z` skips a zero-length closing line only when exactly closed
fn path(data: &[PathTok], width: f64, at: (f64, f64), cx: &mut Ctx) -> Result<(), FormatError> {
    let line = |a: (f64, f64), b: (f64, f64)| TemplatePrim::Line {
        x0: a.0,
        y0: a.1,
        x1: b.0,
        y1: b.1,
        width,
        rgba: BLACK,
    };
    let (mut start, mut pen, mut drawing) = (None::<(f64, f64)>, None::<(f64, f64)>, None::<bool>);
    let mut i = 0usize;
    while let Some(tok) = data.get(i) {
        cx.charge(1)?;
        match tok {
            PathTok::Move => drawing = Some(false),
            PathTok::Line => drawing = Some(true),
            PathTok::Close => {
                if let (Some(p), Some(s)) = (pen, start) {
                    if p != s {
                        cx.push(line(p, s))?;
                    }
                    pen = Some(s);
                }
                drawing = None;
            }
            PathTok::Other => break,
            PathTok::Coord(x) => {
                let (Some(PathTok::Coord(y)), Some(mode)) = (data.get(i + 1), drawing) else {
                    break;
                };
                let p = (at.0 + cx.num(x)?, at.1 + cx.num(y)?);
                if mode {
                    if let Some(from) = pen {
                        cx.push(line(from, p))?;
                    }
                } else {
                    start = Some(p);
                    drawing = Some(true); // pairs after M continue as L (SVG)
                }
                pen = Some(p);
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    Ok(())
}

impl Template {
    /// Parses a `.template` (structure and expression syntax are checked here).
    pub fn parse(bytes: &[u8]) -> Result<Template, FormatError> {
        if bytes.len() > MAX_TEMPLATE_BYTES {
            return Err(FormatError::TooLarge);
        }
        let Ok(Value::Object(root)) = serde_json::from_slice::<Value>(bytes) else {
            return Err(FormatError::Json);
        };
        let list = match root.get("constants") {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(list)) => list.as_slice(),
            Some(_) => return Err(tpl("constants is not a list")),
        };
        let mut scope: Scope = BUILTINS
            .iter()
            .enumerate()
            .map(|(slot, name)| ((*name).to_owned(), slot))
            .collect();
        let mut constants = Vec::new();
        for c in list {
            let Some(map) = c.as_object() else {
                return Err(tpl("constant is not an object"));
            };
            for (name, value) in map {
                if constants.len() >= MAX_CONSTANTS {
                    return Err(tpl("too many constants"));
                }
                // Resolved before its own name is added: it sees built-ins and earlier constants.
                constants.push(num(value, &scope)?);
                scope.insert(name.clone(), BUILTINS.len() + constants.len() - 1);
            }
        }
        Ok(Template {
            items: items(root.get("items"), 0, &scope)?,
            constants,
        })
    }

    /// Evaluates the template for `env` into primitives. Every `env` value must be finite.
    pub fn evaluate(&self, env: &TemplateEnv) -> Result<Vec<TemplatePrim>, FormatError> {
        self.run(env).map(|(prims, _)| prims)
    }

    /// [`Template::evaluate`], also returning the steps it used.
    fn run(&self, env: &TemplateEnv) -> Result<(Vec<TemplatePrim>, u64), FormatError> {
        let TemplateEnv {
            template_width,
            template_height,
            parent_width,
        } = *env;
        if ![template_width, template_height, parent_width]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(tpl("value is not finite"));
        }
        // Slots in BUILTINS order, then one per constant (at most MAX_CONSTANTS).
        let mut slots = Vec::with_capacity(BUILTINS.len() + self.constants.len());
        slots.extend([template_width, template_height, parent_width]);
        let mut cx = Ctx {
            slots,
            stack: Vec::new(),
            width: template_width,
            height: template_height,
            steps: MAX_STEPS,
            text_bytes: 0,
            out: Vec::new(),
        };
        for c in &self.constants {
            let v = cx.num(c)?;
            cx.slots.push(v);
        }
        for item in &self.items {
            emit(item, (0.0, 0.0), &mut cx)?;
        }
        Ok((cx.out, MAX_STEPS.saturating_sub(cx.steps)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RM2: TemplateEnv = TemplateEnv {
        template_width: 1404.0,
        template_height: 1872.0,
        parent_width: 1404.0,
    };

    fn eval(json: &str) -> Result<Vec<TemplatePrim>, FormatError> {
        Template::parse(json.as_bytes())?.evaluate(&RM2)
    }

    fn lines(prims: &[TemplatePrim]) -> Vec<(f64, f64, f64, f64, f64)> {
        prims
            .iter()
            .filter_map(|p| match p {
                TemplatePrim::Line {
                    x0,
                    y0,
                    x1,
                    y1,
                    width,
                    rgba,
                } => {
                    assert_eq!(*rgba, 0x0000_00ff);
                    Some((*x0, *y0, *x1, *y1, *width))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn constants_paths_and_closing() {
        let json = r#"{"formatVersion":1,"constants":[{"narrowLimit":1000},{"step":"templateWidth < narrowLimit ? 90 : 45"}],
            "items":[{"type":"path","boundingBox":{"x":"step","y":10,"width":0,"height":0},"strokeWidth":2,
                      "data":["M",0,0,"L","step",0,"L","step","step","Z"]}]}"#;
        let prims = eval(json).unwrap();
        assert_eq!(
            lines(&prims),
            vec![
                (45.0, 10.0, 90.0, 10.0, 2.0),
                (90.0, 10.0, 90.0, 55.0, 2.0),
                (90.0, 55.0, 45.0, 10.0, 2.0)
            ]
        );
    }

    #[test]
    fn coordinate_pairs_after_m_continue_as_lines_and_unknown_commands_end_a_path() {
        let json =
            r#"{"items":[{"type":"path","data":["M",0,0,10,0,10,10,"C",1,2,3,4,5,6,"L",99,99]}]}"#;
        assert_eq!(
            lines(&eval(json).unwrap()),
            vec![(0.0, 0.0, 10.0, 0.0, 1.0), (10.0, 0.0, 10.0, 10.0, 1.0)]
        );
    }

    #[test]
    fn groups_offset_children_and_repeat_rows() {
        let json = r#"{"items":[{"type":"group","boundingBox":{"x":100,"y":72,"width":0,"height":100},"repeat":{"rows":3},
            "children":[{"type":"path","data":["M",0,0,"L",50,0]}]}]}"#;
        let got = lines(&eval(json).unwrap());
        assert_eq!(
            got,
            vec![
                (100.0, 72.0, 150.0, 72.0, 1.0),
                (100.0, 172.0, 150.0, 172.0, 1.0),
                (100.0, 272.0, 150.0, 272.0, 1.0)
            ]
        );
    }

    #[test]
    fn rows_down_repeat_to_the_page_end() {
        let json = r#"{"items":[{"type":"group","boundingBox":{"x":0,"y":72,"width":1404,"height":100},"repeat":{"rows":"down"},
            "children":[{"type":"path","data":["M",0,0,"L","templateWidth",0]}]}]}"#;
        let got = lines(&eval(json).unwrap());
        assert_eq!(got.len(), 18, "ceil((1872 - 72) / 100)");
        assert_eq!(got.last().map(|l| l.1), Some(1772.0));
        let flat = r#"{"items":[{"type":"group","boundingBox":{"x":0,"y":0,"width":10,"height":0},"repeat":{"rows":"down"},"children":[{"type":"path","data":["M",0,0,"L",1,0]}]}]}"#;
        assert_eq!(
            lines(&eval(flat).unwrap()).len(),
            1,
            "a zero step repeats once"
        );
    }

    #[test]
    fn columns_and_expression_counts() {
        let json = r#"{"items":[{"type":"group","boundingBox":{"x":0,"y":0,"width":200,"height":50},
            "repeat":{"rows":"1 + 1","columns":"right"},"children":[{"type":"path","data":["M",0,0,"L",0,10]}]}]}"#;
        assert_eq!(
            lines(&eval(json).unwrap()).len(),
            2 * 8,
            "2 rows x ceil(1404 / 200) columns"
        );
        let negative = r#"{"items":[{"type":"group","repeat":{"rows":-3},"children":[{"type":"path","data":["M",0,0,"L",1,0]}]}]}"#;
        assert!(eval(negative).unwrap().is_empty());
    }

    #[test]
    fn text_visibility_and_unknown_items() {
        let json = r#"{"items":[
            {"type":"text","text":"Notes","fontSize":40,"position":{"x":"templateWidth / 2","y":60}},
            {"type":"text","text":"Hidden","visible":"templateWidth > 2000"},
            {"type":"sparkle","data":[1]},
            {"type":"group","visible":0,"children":[{"type":"path","data":["M",0,0,"L",1,1]}]}]}"#;
        let prims = eval(json).unwrap();
        assert_eq!(
            prims,
            vec![TemplatePrim::Text {
                x: 702.0,
                y: 60.0,
                size: 40.0,
                text: "Notes".to_owned(),
                rgba: 0x0000_00ff
            }]
        );
    }

    #[test]
    fn malformed_templates_are_errors() {
        let cases = [
            (r#"[]"#, FormatError::Json),
            (r#"{"#, FormatError::Json),
            (
                r#"{"constants":[3]}"#,
                FormatError::Template("constant is not an object".into()),
            ),
            (
                r#"{"constants":[{"a":"1 +"}]}"#,
                FormatError::Template("expected a value".into()),
            ),
            (
                r#"{"constants":[{"a":true}]}"#,
                FormatError::Template("not a number or expression".into()),
            ),
            (
                r#"{"items":[{"type":"path","data":["M","nope",0]}]}"#,
                FormatError::Template("unknown name".into()),
            ),
            (
                r#"{"items":[{"type":"group","repeat":{"rows":1000000000},"children":[]}]}"#,
                FormatError::Template("repeat too large".into()),
            ),
            (
                r#"{"items":{}}"#,
                FormatError::Template("items is not a list".into()),
            ),
        ];
        for (json, want) in cases {
            assert_eq!(eval(json).err(), Some(want), "{json}");
        }
        let deep = format!(
            r#"{{"items":[{}{}]}}"#,
            r#"{"type":"group","children":["#.repeat(20),
            "]}".repeat(20)
        );
        assert_eq!(
            eval(&deep).err(),
            Some(FormatError::Template("items nested too deep".into()))
        );
        let huge = r#"{"items":[{"type":"path","data":["M",0,0,"L",1e308,0]}],"constants":[{"big":"1e308 * 10"}]}"#;
        assert_eq!(
            eval(huge).err(),
            Some(FormatError::Template("value is not finite".into()))
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "100,000 primitives are slow under miri")]
    fn too_many_primitives_are_an_error() {
        let many = r#"{"items":[{"type":"group","repeat":{"rows":10000},"children":[{"type":"path","data":["M",0,0,"L",1,0,"L",2,0,"L",3,0,"L",4,0,"L",5,0,"L",6,0,"L",7,0,"L",8,0,"L",9,0,"L",10,0,"L",11,0]}]}]}"#;
        assert_eq!(
            eval(many).err(),
            Some(FormatError::Template("too many primitives".into()))
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "1 MiB input is slow under miri")]
    fn oversized_templates_are_refused() {
        let big = vec![b' '; MAX_TEMPLATE_BYTES + 1];
        assert!(matches!(Template::parse(&big), Err(FormatError::TooLarge)));
    }

    #[test]
    fn non_finite_environments_fail_cleanly() {
        let t = Template::parse(
            br#"{"items":[{"type":"path","data":["M",0,0,"L","templateWidth",0]}]}"#,
        )
        .unwrap();
        let env = TemplateEnv {
            template_width: f64::NAN,
            ..RM2
        };
        assert_eq!(
            t.evaluate(&env).err(),
            Some(FormatError::Template("value is not finite".into()))
        );
    }

    // Hostile-input bounds beyond the brief's table (A7 hardening).

    /// `levels` groups of 10,000 copies each, nested, around a path that draws nothing.
    fn nested_empty_repeats(levels: usize) -> String {
        let open = r#"{"type":"group","repeat":{"rows":10000},"children":["#.repeat(levels);
        let close = "]}".repeat(levels);
        format!(r#"{{"items":[{open}{{"type":"path","data":[]}}{close}]}}"#)
    }

    #[test]
    #[cfg_attr(miri, ignore = "ten million steps are slow under miri")]
    fn work_is_bounded_even_when_nothing_is_drawn() {
        // 10^8 and 10^12 item copies, zero primitives: MAX_PRIMS never fires, the step budget does.
        for levels in [2, 3] {
            assert_eq!(
                eval(&nested_empty_repeats(levels)).err(),
                Some(FormatError::Template("template too complex".into())),
                "{levels} levels"
            );
        }
        // One level (10,000 copies) is well inside the budget.
        assert_eq!(eval(&nested_empty_repeats(1)), Ok(Vec::new()));
    }

    #[test]
    fn output_text_is_bounded() {
        let label = |len: usize, rows: u32| {
            format!(
                r#"{{"items":[{{"type":"group","repeat":{{"rows":{rows}}},"children":[{{"type":"text","text":"{}"}}]}}]}}"#,
                "x".repeat(len)
            )
        };
        // 10,000 copies of a 1,000-byte label would be 10 MB of output text.
        assert_eq!(
            eval(&label(1000, 10_000)).err(),
            Some(FormatError::Template("too much text".into()))
        );
        assert_eq!(eval(&label(1000, 100)).map(|p| p.len()), Ok(100));
    }

    #[test]
    fn the_environment_must_be_finite_even_when_unused() {
        let t = Template::parse(br#"{"items":[]}"#).unwrap();
        for env in [
            TemplateEnv {
                template_height: f64::INFINITY,
                ..RM2
            },
            TemplateEnv {
                parent_width: f64::NAN,
                ..RM2
            },
        ] {
            assert_eq!(
                t.evaluate(&env).err(),
                Some(FormatError::Template("value is not finite".into()))
            );
        }
    }

    #[test]
    fn item_nesting_allows_exactly_sixteen_groups() {
        let nest = |groups: usize| {
            format!(
                r#"{{"items":[{}{{"type":"path","data":["M",0,0,"L",1,0]}}{}]}}"#,
                r#"{"type":"group","children":["#.repeat(groups),
                "]}".repeat(groups)
            )
        };
        assert_eq!(eval(&nest(16)).map(|p| p.len()), Ok(1));
        assert_eq!(
            eval(&nest(17)).err(),
            Some(FormatError::Template("items nested too deep".into()))
        );
    }

    #[test]
    fn deep_json_is_a_json_error_not_a_stack_overflow() {
        // serde_json's recursion limit (128) refuses these before any of our recursion runs.
        assert_eq!(
            Template::parse("[".repeat(100_000).as_bytes()).err(),
            Some(FormatError::Json)
        );
        let deep = format!(r#"{{"items":{}{}}}"#, "[".repeat(200), "]".repeat(200));
        assert_eq!(
            Template::parse(deep.as_bytes()).err(),
            Some(FormatError::Json)
        );
    }

    /// RUSTSEC-2026-0650 (`raw_value_trigger`): the advisory's 400 layers are over `MAX_TEMPLATE_BYTES`,
    /// but the deepest input under it (310 layers at 1 MiB) is far deeper than a 2 MiB stack survived with
    /// serde_json 1.0.154 and `raw_value` (76 layers optimised), so the bound alone would not have stopped
    /// it. Parsed on a product thread's stack: the key is plain data here, a template without items; with
    /// `raw_value` on, 1.0.157 refuses it.
    #[test]
    #[cfg_attr(miri, ignore = "starts a child process")]
    fn rustsec_2026_0650_nested_raw_values_return_cleanly() {
        use crate::raw_value_trigger::{by_feature, deepest, on_parse_stack, ran_in_child, wrap};
        if ran_in_child("template::tests::rustsec_2026_0650_nested_raw_values_return_cleanly") {
            return;
        }
        let (layers, input) = deepest(|t| t.len() <= MAX_TEMPLATE_BYTES);
        println!("template: {layers} layers, {} bytes", input.len());
        assert_eq!(
            Template::parse(wrap(&input).as_bytes()).err(),
            Some(FormatError::TooLarge),
            "one more layer is over the bound"
        );
        let prims = on_parse_stack(move || -> Result<usize, FormatError> {
            Ok(Template::parse(input.as_bytes())?.evaluate(&RM2)?.len())
        });
        assert_eq!(prims, by_feature(Ok(0), Err(FormatError::Json)));
    }

    // Fix round 1.

    /// Every expression a parsed template holds.
    fn exprs(t: &Template) -> Vec<&Expr> {
        fn walk<'a>(items: &'a [Item], out: &mut Vec<&'a Expr>) {
            let num = |n: &'a Num, out: &mut Vec<&'a Expr>| {
                if let Num::Expr(e) = n {
                    out.push(e);
                }
            };
            for item in items {
                for n in item.visible.iter().chain(&item.bbox) {
                    num(n, out);
                }
                for rep in [&item.rows, &item.columns].into_iter().flatten() {
                    if let Repeat::Count(n) = rep {
                        num(n, out);
                    }
                }
                match &item.kind {
                    Kind::Group(children) => walk(children, out),
                    Kind::Path { data, width } => {
                        num(width, out);
                        for tok in data {
                            if let PathTok::Coord(n) = tok {
                                num(n, out);
                            }
                        }
                    }
                    Kind::Text { size, x, y, .. } => {
                        for n in [size, x, y] {
                            num(n, out);
                        }
                    }
                }
            }
        }
        let mut out = Vec::new();
        for c in &t.constants {
            if let Num::Expr(e) = c {
                out.push(e);
            }
        }
        walk(&t.items, &mut out);
        out
    }

    #[test]
    fn names_are_resolved_to_slots_when_the_template_is_parsed() {
        // A 1,000-byte name costs one step per use, so its lookup must not hash or compare
        // the name during evaluation: after parsing no expression may look a name up.
        let long = "n".repeat(1000);
        let json = |extra: &str| {
            format!(
                r#"{{"constants":[{{"{long}":3}},{{"rows":"{long} * 2"}}{extra}],"items":[{{"type":"group","repeat":{{"rows":"rows"}},"children":[{{"type":"path","data":["M","{long}",0,"L","{long}","templateHeight"]}}]}},{{"type":"text","visible":0,"text":"","position":{{"x":"neverDefined"}}}}]}}"#
            )
        };
        let t = Template::parse(json("").as_bytes()).unwrap();
        let held: Vec<usize> = exprs(&t).iter().map(|e| e.names()).collect();
        assert!(held.len() >= 6, "{held:?}");
        assert!(held.iter().all(|&n| n == 0), "names left: {held:?}");
        // An unknown name fails only when evaluated: `neverDefined` sits in a hidden item, so
        // this template draws its 6 lines ...
        assert_eq!(t.evaluate(&RM2).map(|p| p.len()), Ok(6));
        // ... while one in a constant, which is always evaluated, fails the template.
        let failing = Template::parse(json(r#",{"undefinedLater":"later"}"#).as_bytes()).unwrap();
        assert_eq!(
            failing.evaluate(&RM2).err(),
            Some(FormatError::Template("unknown name".into()))
        );
    }

    #[test]
    fn step_accounting_is_exact_and_ignores_name_length() {
        let template = |k: &str| {
            format!(
                r#"{{"constants":[{{"{k}":"1 + 2"}}],"items":[{{"type":"group","repeat":{{"rows":2}},"children":[{{"type":"path","data":["M",0,0,"L","{k}",0]}}]}}]}}"#
            )
        };
        let steps = |json: &str| {
            Template::parse(json.as_bytes())
                .unwrap()
                .run(&RM2)
                .map(|(p, s)| (p.len(), s))
        };
        // Constant `1 + 2`: 3 instructions.
        // Group: visit 1 + bbox 4 literals + rows literal 1 = 6.
        // Each of its 2 copies: copy 1 + path visit 1 + bbox 4 + path copy 1 + width 1
        //   + `M` 1 + pair (1 token step + 2 literals) 3 + `L` 1 + pair (1 + slot load 1 + 1) 3
        //   = 16.
        let want = 3 + 6 + 2 * 16;
        assert_eq!(steps(&template("k")), Ok((2, want)));
        // A name's length costs nothing at evaluation: it was resolved to a slot while parsing.
        assert_eq!(steps(&template(&"k".repeat(1024))), Ok((2, want)));
    }

    #[test]
    fn m_l_and_z_stay_commands_whatever_the_constants() {
        // The format's own commands (R3 §5.2) are never taken over by a constant.
        let json = |name: &str| {
            format!(
                r#"{{"constants":[{{"{name}":5}}],"items":[{{"type":"path","data":["M",0,0,"L",10,0,"L",10,10,"Z"]}}]}}"#
            )
        };
        let want = vec![
            (0.0, 0.0, 10.0, 0.0, 1.0),
            (10.0, 0.0, 10.0, 10.0, 1.0),
            (10.0, 10.0, 0.0, 0.0, 1.0),
        ];
        for name in ["M", "L", "Z"] {
            assert_eq!(lines(&eval(&json(name)).unwrap()), want, "constant {name}");
        }
    }

    #[test]
    fn one_letter_constants_are_coordinates_in_path_data() {
        let json =
            r#"{"constants":[{"w":100}],"items":[{"type":"path","data":["M",0,0,"L","w",0]}]}"#;
        assert_eq!(
            lines(&eval(json).unwrap()),
            vec![(0.0, 0.0, 100.0, 0.0, 1.0)]
        );
        // A declared constant wins over an SVG command letter.
        let shadow = r#"{"constants":[{"C":7}],"items":[{"type":"path","data":["M",0,0,"C",0]}]}"#;
        assert_eq!(
            lines(&eval(shadow).unwrap()),
            vec![(0.0, 0.0, 7.0, 0.0, 1.0)]
        );
        // A letter that is no SVG command is a name, so an undeclared one is an error.
        let undeclared = r#"{"items":[{"type":"path","data":["M",0,0,"L","w",0]}]}"#;
        assert_eq!(
            eval(undeclared).err(),
            Some(FormatError::Template("unknown name".into()))
        );
    }

    #[test]
    fn constants_must_be_a_list() {
        assert_eq!(
            eval(r#"{"constants":{"a":1},"items":[]}"#).err(),
            Some(FormatError::Template("constants is not a list".into()))
        );
        // `null` is treated like an absent key.
        assert_eq!(eval(r#"{"constants":null,"items":[]}"#), Ok(Vec::new()));
    }

    #[test]
    fn origins_must_stay_finite() {
        for json in [
            // Nothing is drawn, but the inner origin overflows.
            r#"{"items":[{"type":"group","boundingBox":{"y":1e308},"children":[{"type":"group","boundingBox":{"y":1e308},"children":[]}]}]}"#,
            // The second copy's offset overflows.
            r#"{"items":[{"type":"group","boundingBox":{"x":1e308,"width":1e308},"repeat":{"columns":3},"children":[]}]}"#,
            // An origin of -infinity used to reach "down" (and report repeat too large).
            r#"{"items":[{"type":"group","boundingBox":{"y":-1e308},"children":[{"type":"group","boundingBox":{"y":-1e308,"height":10},"repeat":{"rows":"down"},"children":[]}]}]}"#,
        ] {
            assert_eq!(
                eval(json).err(),
                Some(FormatError::Template("value is not finite".into())),
                "{json}"
            );
        }
    }

    mod props {
        use super::*;
        use proptest::prelude::*;
        use serde_json::{Value, json};

        const KEYS: &[&str] = &[
            "type",
            "children",
            "data",
            "repeat",
            "rows",
            "columns",
            "boundingBox",
            "x",
            "y",
            "width",
            "height",
            "visible",
            "text",
            "fontSize",
            "position",
            "strokeWidth",
            "margin",
        ];
        const STRINGS: &[&str] = &[
            "group",
            "path",
            "text",
            "M",
            "L",
            "Z",
            "C",
            "down",
            "right",
            "templateWidth",
            "templateHeight / 2",
            "margin",
            "1 +",
            "x > 1 ? 2 : 3",
            "10000",
            "1e308 * 10",
            "f(1)",
        ];

        fn value() -> impl Strategy<Value = Value> {
            let number = prop_oneof![
                Just(0.0),
                Just(-3.0),
                Just(52.0),
                Just(10_000.0),
                Just(1e-300),
                Just(1e308),
                -1e4f64..1e4,
            ];
            let leaf = prop_oneof![
                Just(Value::Null),
                any::<bool>().prop_map(Value::Bool),
                number.prop_map(|f| json!(f)),
                prop::sample::select(STRINGS).prop_map(|s| Value::String(s.to_owned())),
            ];
            leaf.prop_recursive(6, 96, 8, |inner| {
                prop_oneof![
                    prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
                    prop::collection::vec((prop::sample::select(KEYS), inner), 0..8).prop_map(
                        |kv| {
                            Value::Object(kv.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
                        }
                    ),
                ]
            })
        }

        proptest! {
            #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]
            #[test]
            #[cfg_attr(miri, ignore = "slow under miri")]
            fn arbitrary_templates_never_panic(constants in value(), items in value()) {
                let root = json!({"formatVersion": 1, "constants": [{"margin": 60}, constants], "items": items});
                let bytes = serde_json::to_vec(&root).unwrap();
                if let Ok(t) = Template::parse(&bytes) {
                    let _ = t.evaluate(&RM2);
                }
            }
        }
    }
}
