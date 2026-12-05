// SPDX-License-Identifier: AGPL-3.0-or-later
//! Methods templates: parsing and evaluation never panic and respect the primitive and text
//! limits. An input that starts with a 0x00 byte (never the start of JSON) carries its drawing
//! environment in the next 24 bytes (three little-endian f64: template width, template height,
//! parent width; any value, NaN and infinities included) and the template after them; any other
//! input is a template drawn on the reMarkable 2 page. Each template body is tried twice: as a
//! whole `.template`, and (when it is UTF-8 and short enough to be one) as an expression placed
//! in a constant and in item fields, so the private expression parser and evaluator see raw
//! fuzz input without a JSON wrapper to get past.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pl_format::template::{Template, TemplateEnv, TemplatePrim};

/// Longest expression source the template parser accepts (A7 `expr::MAX_SOURCE`).
const MAX_EXPRESSION: usize = 1024;

/// The reMarkable 2 page.
const RM2: TemplateEnv = TemplateEnv {
    template_width: 1404.0,
    template_height: 1872.0,
    parent_width: 1404.0,
};

/// The environment and the template bytes of one input (format in the module doc).
fn split(data: &[u8]) -> (TemplateEnv, &[u8]) {
    let Some((0, rest)) = data.split_first() else {
        return (RM2, data);
    };
    let Some((env, body)) = rest.split_first_chunk::<24>() else {
        return (RM2, data);
    };
    let f = |i: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&env[i * 8..i * 8 + 8]);
        f64::from_le_bytes(b)
    };
    let env = TemplateEnv {
        template_width: f(0),
        template_height: f(1),
        parent_width: f(2),
    };
    (env, body)
}

fn check(bytes: &[u8], env: &TemplateEnv) {
    if let Ok(template) = Template::parse(bytes)
        && let Ok(prims) = template.evaluate(env)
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
    let (env, body) = split(data);
    check(body, &env);
    if let Ok(src) = std::str::from_utf8(body)
        && src.len() <= MAX_EXPRESSION
    {
        let e = quoted(src);
        // As a constant that later fields use by name.
        check(
            format!(r#"{{"constants":[{{"e":{e}}}],"items":[{{"type":"path","data":["M","e",0,"L","e","e"]}}]}}"#).as_bytes(),
            &env,
        );
        // Directly in the fields that take expressions.
        check(
            format!(r#"{{"items":[{{"type":"text","text":"x","fontSize":{e},"position":{{"x":{e},"y":{e}}}}},{{"type":"path","visible":{e},"strokeWidth":{e},"boundingBox":{{"x":{e},"y":{e},"width":{e},"height":{e}}},"data":["M",{e},0,"L",0,{e}]}}]}}"#)
                .as_bytes(),
            &env,
        );
    }
});
