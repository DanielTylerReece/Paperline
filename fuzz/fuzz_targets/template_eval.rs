// SPDX-License-Identifier: AGPL-3.0-or-later
//! Methods templates: parsing and evaluation never panic and respect the primitive and text
//! limits. Each input is tried twice: as a whole `.template`, and (when it is UTF-8 and short
//! enough to be one) as an expression placed in a constant and in item fields, so the private
//! expression parser and evaluator see raw fuzz input without a JSON wrapper to get past.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pl_format::template::{Template, TemplateEnv, TemplatePrim};

/// Longest expression source the template parser accepts (A7 `expr::MAX_SOURCE`).
const MAX_EXPRESSION: usize = 1024;

const ENV: TemplateEnv = TemplateEnv {
    template_width: 1404.0,
    template_height: 1872.0,
    parent_width: 1404.0,
};

fn check(bytes: &[u8]) {
    if let Ok(template) = Template::parse(bytes)
        && let Ok(prims) = template.evaluate(&ENV)
    {
        assert!(prims.len() <= 100_000, "MAX_PRIMS");
        let text: usize = prims
            .iter()
            .map(|p| match p {
                TemplatePrim::Text { text, .. } => text.len(),
                _ => 0,
            })
            .sum();
        assert!(text <= 1 << 20, "MAX_TEXT_BYTES");
    }
}

/// `src` as a JSON string literal.
fn quoted(src: &str) -> String {
    let mut q = String::with_capacity(src.len() + 2);
    q.push('"');
    for c in src.chars() {
        match c {
            '"' => q.push_str("\\\""),
            '\\' => q.push_str("\\\\"),
            c if u32::from(c) < 0x20 => q.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => q.push(c),
        }
    }
    q.push('"');
    q
}

fuzz_target!(|data: &[u8]| {
    check(data);
    if let Ok(src) = std::str::from_utf8(data)
        && src.len() <= MAX_EXPRESSION
    {
        let e = quoted(src);
        // As a constant that later fields use by name.
        check(format!(r#"{{"constants":[{{"e":{e}}}],"items":[{{"type":"path","data":["M","e",0,"L","e","e"]}}]}}"#).as_bytes());
        // Directly in the fields that take expressions.
        check(
            format!(r#"{{"items":[{{"type":"text","text":"x","fontSize":{e},"position":{{"x":{e},"y":{e}}}}},{{"type":"path","visible":{e},"strokeWidth":{e},"boundingBox":{{"x":{e},"y":{e},"width":{e},"height":{e}}},"data":["M",{e},0,"L",0,{e}]}}]}}"#)
                .as_bytes(),
        );
    }
});
