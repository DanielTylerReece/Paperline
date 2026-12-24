// SPDX-License-Identifier: AGPL-3.0-or-later
//! The two inputs of one scenario run (Task F2d): the marks file F2a's sink writes (`PAPERLINE_PERF_MARKS`, index
//! CA104) and the steps of F2c's `result.json` (index CA109).
//!
//! A marks file holds one JSON object per line: `{"t","m","a"}` a mark (the registry's name and its argument),
//! `{"t","f","sync","gui","render"}` a swapped frame of window `f` (0 the library window, documents from 1), and
//! `{"t","dropped"}` the records dropped since the previous such line, so a reader sums them. Times are nanoseconds
//! on the sink's clock, which starts at `perf_init`; a step's `t_begin` and `t_end` are on the same clock.

use serde_json::Value;

/// One named mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkLine {
    /// Nanoseconds on the marks clock.
    pub t: u64,
    /// The registry's name (`main`, `first_frame`, `viewport_sharp`, …).
    pub name: String,
    /// The mark's argument (a page, a row, a step index, a count).
    pub arg: i64,
}

/// One swapped frame of one window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameLine {
    /// Nanoseconds on the marks clock (the swap).
    pub t: u64,
    /// 0 the library window, documents from 1.
    pub window: u32,
    /// Render-thread sync, ns.
    pub sync: u64,
    /// GUI-thread work for the frame, ns.
    pub gui: u64,
    /// Render-thread render, ns (no §14 row reads it).
    pub render: u64,
}

/// A parsed marks file: marks and frames each in time order, and the dropped records summed.
#[derive(Debug, Default)]
pub struct Marks {
    /// Every mark, by time (file order among equal times).
    pub marks: Vec<MarkLine>,
    /// Every frame, by time (file order among equal times).
    pub frames: Vec<FrameLine>,
    /// Records the sink could not write (the sum of every `dropped` line).
    pub dropped: u64,
}

/// Parses a marks file. Empty lines are skipped; a malformed line is refused as `line N: <reason>`.
pub fn parse(text: &str) -> Result<Marks, String> {
    let mut out = Marks::default();
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line) else {
            return Err(format!("line {n}: not a JSON object"));
        };
        let unsigned = |key: &str| {
            obj.get(key)
                .and_then(Value::as_u64)
                .ok_or_else(|| format!("line {n}: missing {key}"))
        };
        let t = unsigned("t")?;
        if let Some(name) = obj.get("m") {
            let name = name
                .as_str()
                .ok_or_else(|| format!("line {n}: m is not a string"))?;
            let arg = obj
                .get("a")
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("line {n}: missing a"))?;
            out.marks.push(MarkLine {
                t,
                name: name.to_owned(),
                arg,
            });
        } else if obj.contains_key("f") {
            let window = u32::try_from(unsigned("f")?)
                .map_err(|_| format!("line {n}: f is not a window number"))?;
            out.frames.push(FrameLine {
                t,
                window,
                sync: unsigned("sync")?,
                gui: unsigned("gui")?,
                render: unsigned("render")?,
            });
        } else if obj.contains_key("dropped") {
            out.dropped = out.dropped.saturating_add(unsigned("dropped")?);
        } else {
            return Err(format!(
                "line {n}: neither a mark, a frame nor a dropped count"
            ));
        }
    }
    // Stable: records with equal times keep their file order.
    out.marks.sort_by_key(|m| m.t);
    out.frames.sort_by_key(|f| f.t);
    Ok(out)
}

impl Marks {
    /// The first mark named `name` at or after `t`.
    pub fn first_after(&self, name: &str, t: u64) -> Option<&MarkLine> {
        self.marks.iter().find(|m| m.name == name && m.t >= t)
    }

    /// Every mark named `name`, by time.
    pub fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a MarkLine> + 'a {
        self.marks.iter().filter(move |m| m.name == name)
    }
}

/// One step of a scenario run, as `result.json` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepWindow {
    /// The step's index in the scenario file.
    pub index: u64,
    /// The op (`open`, `wait_sharp`, `fling`, …).
    pub op: String,
    /// The §14 row it measures (`P3`, …), or empty.
    pub measure: String,
    /// When the step began, ns on the marks clock.
    pub t_begin: u64,
    /// When it ended, ns on the marks clock.
    pub t_end: u64,
    /// Whether it succeeded; a failed step's marks are not measured.
    pub ok: bool,
    /// The step's detail (`sharp before the step`, `turns 10`, …).
    pub detail: String,
}

/// The `steps` of a `result.json`, missing fields as zero, empty or false.
pub fn steps(result: &Value) -> Vec<StepWindow> {
    let Some(list) = result.get("steps").and_then(Value::as_array) else {
        return Vec::new();
    };
    let text = |step: &Value, key: &str| {
        step.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let number = |step: &Value, key: &str| step.get(key).and_then(Value::as_u64).unwrap_or(0);
    list.iter()
        .map(|step| StepWindow {
            index: number(step, "index"),
            op: text(step, "op"),
            measure: text(step, "measure"),
            t_begin: number(step, "t_begin"),
            t_end: number(step, "t_end"),
            ok: step.get("ok").and_then(Value::as_bool).unwrap_or(false),
            detail: text(step, "detail"),
        })
        .collect()
}

/// One scenario run: its marks and its `result.json`.
#[derive(Debug)]
pub struct Run {
    /// `<scenario>/<n>`, as the run directory is named.
    pub name: String,
    /// The parsed marks file.
    pub marks: Marks,
    /// The parsed `result.json`.
    pub result: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_marks_frames_and_dropped_lines() {
        let m = parse("{\"t\":1,\"m\":\"main\",\"a\":0}\n\n{\"t\":2,\"f\":3,\"sync\":4,\"gui\":5,\"render\":6}\n{\"t\":9,\"dropped\":2}\n").unwrap();
        assert_eq!(m.marks.len(), 1);
        assert_eq!((m.frames[0].window, m.frames[0].gui), (3, 5));
        assert_eq!(m.dropped, 2);
        assert_eq!(m.first_after("main", 0).map(|x| x.t), Some(1));
    }

    #[test]
    fn a_malformed_line_names_its_number() {
        assert_eq!(
            parse("{\"t\":1,\"m\":\"main\",\"a\":0}\nnot json\n").err(),
            Some("line 2: not a JSON object".to_owned())
        );
    }

    #[test]
    fn steps_are_read_from_the_result() {
        let r = serde_json::json!({"steps": [{"index": 2, "op": "jump", "measure": "P6", "ok": true, "t_begin": 5, "t_end": 9, "detail": ""}]});
        let s = steps(&r);
        assert_eq!(
            (
                s[0].index,
                s[0].op.as_str(),
                s[0].measure.as_str(),
                s[0].t_begin,
                s[0].t_end
            ),
            (2, "jump", "P6", 5, 9)
        );
    }

    /// A `dropped` line counts the drops since the previous one (index CA104), and the writer thread may write a
    /// record taken on another thread after a later one: marks and frames are put in time order.
    #[test]
    fn dropped_counts_add_up_and_records_are_ordered_by_time() {
        let m = parse(
            "{\"t\":5,\"m\":\"step\",\"a\":1}\n{\"t\":3,\"m\":\"step\",\"a\":0}\n{\"t\":4,\"dropped\":2}\n\
             {\"t\":8,\"f\":1,\"sync\":0,\"gui\":0,\"render\":0}\n{\"t\":7,\"f\":1,\"sync\":0,\"gui\":0,\"render\":0}\n\
             {\"t\":9,\"dropped\":3}\n",
        )
        .unwrap();
        assert_eq!(m.dropped, 5);
        assert_eq!(m.named("step").map(|x| x.arg).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(m.frames.iter().map(|f| f.t).collect::<Vec<_>>(), [7, 8]);
        assert_eq!(m.first_after("step", 4).map(|x| x.arg), Some(1));
        assert_eq!(m.first_after("step", 6), None);
    }

    #[test]
    fn a_line_without_its_fields_is_refused_by_number() {
        assert_eq!(
            parse("{\"m\":\"main\",\"a\":0}\n").err(),
            Some("line 1: missing t".to_owned())
        );
        assert_eq!(
            parse("\n{\"t\":1,\"m\":\"main\"}\n").err(),
            Some("line 2: missing a".to_owned())
        );
        assert_eq!(
            parse("{\"t\":1,\"f\":1,\"sync\":1,\"gui\":1}\n").err(),
            Some("line 1: missing render".to_owned())
        );
        assert_eq!(
            parse("{\"t\":1,\"x\":1}\n").err(),
            Some("line 1: neither a mark, a frame nor a dropped count".to_owned())
        );
        assert_eq!(
            parse("[1]\n").err(),
            Some("line 1: not a JSON object".to_owned())
        );
    }

    #[test]
    fn missing_step_fields_read_as_zero_empty_or_false() {
        let r = serde_json::json!({"steps": [{"op": "fling"}, {"index": 4, "ok": true, "detail": "sharp before the step"}]});
        let s = steps(&r);
        assert_eq!(
            s,
            [
                StepWindow {
                    index: 0,
                    op: "fling".to_owned(),
                    measure: String::new(),
                    t_begin: 0,
                    t_end: 0,
                    ok: false,
                    detail: String::new(),
                },
                StepWindow {
                    index: 4,
                    op: String::new(),
                    measure: String::new(),
                    t_begin: 0,
                    t_end: 0,
                    ok: true,
                    detail: "sharp before the step".to_owned(),
                },
            ]
        );
        assert!(steps(&serde_json::json!({})).is_empty());
    }
}
