// SPDX-License-Identifier: AGPL-3.0-or-later
//! The input of RUSTSEC-2026-0650 (serde-rs/json#1383) and the child-process runner of its regression
//! tests, which live next to each parse of server JSON into a `serde_json::Value` (the user token's claims in
//! `auth/jwt.rs`, notification messages in `notify.rs`, the root reply in `transport/verify.rs`). A copy of
//! `pl-format/src/raw_value_trigger.rs`, which covers the tablet files: identical apart from this paragraph,
//! the child variable and `ADVISORY_LAYERS`, which only pl-format's tests use (its bounds admit 400 layers).
//!
//! With its `raw_value` feature, serde_json before 1.0.157 reads an object keyed
//! `$serde_json::private::RawValue` as a raw value and parses that string again with a fresh recursion
//! limit. Every layer of the advisory's input stays under the limit (128), but the parses recurse into each
//! other once per layer until the stack overflows and the process aborts. 1.0.157 refuses a raw value nested
//! in a raw value. Nothing in Paperline's dependency graph enables `raw_value` (`cargo tree -e features -i
//! serde_json`), so here the key is plain data; a new dependency could enable it through feature
//! unification, so every test checks the outcome for both ([`by_feature`]). A stack overflow aborts
//! the whole process, so each test runs its parse in a child copy of the test binary ([`ran_in_child`]),
//! on a thread with the stack product threads get ([`on_parse_stack`]).

use serde_json::Value;

/// The key serde_json's `raw_value` feature reads as a raw value.
const TOKEN: &str = "$serde_json::private::RawValue";
/// Brackets around each layer, as in the advisory: 120 keeps every single parse under serde_json's
/// recursion limit, so only the chain of parses grows the stack.
const BRACKETS: usize = 120;
/// The advisory's crashing example (1,706,801 bytes). With serde_json 1.0.154 and `raw_value` it
/// overflowed an 8 MiB main thread (optimised; 200 layers did not); a 2 MiB thread overflowed from 77
/// layers optimised and from 11 unoptimised (measured for G7). pl-sync's 64 KiB bounds admit 57 to 68.
const ADVISORY_LAYERS: usize = 400;
/// 2 MiB, the stack of std and tokio threads: no product thread sets its own, so it is the smallest stack
/// a product parse runs on (the main thread has 8 MiB).
const PARSE_STACK: usize = 2 << 20;
/// Set in the child copy of the test binary.
const CHILD: &str = "PL_SYNC_TEST_RAW_VALUE_CHILD";
/// What the child prints once its parse has returned.
const RETURNED: &str = "raw-value trigger: the parse returned";

/// One more layer around `text`: `{"$serde_json::private::RawValue":"[…[text]…]"}`. The quotes and
/// backslashes inside the string are written `\u0022` and `\u005c`, so a layer adds five bytes per earlier
/// escape instead of doubling them: 100, 200 and 400 layers are the advisory's 127 KB, 453 KB and 1.7 MB.
pub(crate) fn wrap(text: &str) -> String {
    let inner = format!("{}{text}{}", "[".repeat(BRACKETS), "]".repeat(BRACKETS));
    let escaped = inner.replace('\\', "\\u005c").replace('"', "\\u0022");
    format!("{{\"{TOKEN}\":\"{escaped}\"}}")
}

/// The advisory's input (its `payload(layers)`): `layers` layers around `1`.
pub(crate) fn nest(layers: usize) -> String {
    (0..layers).fold("1".to_owned(), |text, _| wrap(&text))
}

/// The deepest input that `fits` (a size bound), and its layer count.
pub(crate) fn deepest(fits: impl Fn(&str) -> bool) -> (usize, String) {
    let (mut layers, mut text) = (0, "1".to_owned());
    loop {
        let next = wrap(&text);
        if !fits(&next) {
            return (layers, text);
        }
        layers += 1;
        text = next;
    }
}

/// Whether this build's serde_json reads the RawValue key as a raw value (its `raw_value` feature): one
/// layer then reads as the array inside it, not as an object.
fn raw_value_feature() -> bool {
    !matches!(
        serde_json::from_str::<Value>(&nest(1)),
        Ok(Value::Object(_))
    )
}

/// The outcome a test expects: `off` where the key is plain data (Paperline's build), `on` where serde_json
/// reads it as a raw value ([`raw_value_feature`]).
pub(crate) fn by_feature<T>(off: T, on: T) -> T {
    if raw_value_feature() { on } else { off }
}

/// In the parent: runs `test` (its path in this test binary) again in a child copy and returns true once
/// the child exited normally after its parse returned; the caller then returns. In the child: false, and
/// the caller runs its parse.
pub(crate) fn ran_in_child(test: &str) -> bool {
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    print!("{stdout}");
    assert!(
        out.status.success(),
        "{test}: the child {} (a stack overflow aborts it with SIGABRT)\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains(RETURNED), "{test}: the child ran no parse");
    true
}

/// Runs `parse` on a thread with [`PARSE_STACK`] and reports that it returned.
pub(crate) fn on_parse_stack<T: Send + 'static>(parse: impl FnOnce() -> T + Send + 'static) -> T {
    let result = std::thread::Builder::new()
        .stack_size(PARSE_STACK)
        .spawn(parse)
        .unwrap()
        .join()
        .unwrap();
    println!("{RETURNED}");
    result
}

#[test]
#[cfg_attr(miri, ignore = "slow under miri")]
fn the_input_is_the_advisorys() {
    // The sizes serde-rs/json#1383 reports for 100, 200 and 400 layers.
    assert_eq!(
        [100, 200, ADVISORY_LAYERS].map(|layers| nest(layers).len()),
        [126_701, 453_401, 1_706_801]
    );
    let two = nest(2);
    assert!(two.starts_with(r#"{"$serde_json::private::RawValue":"[[["#));
    assert!(two.contains(r"[{\u0022$serde_json::private::RawValue\u0022:\u0022[[["));
    assert!(two.contains(r"[1]"));
    // A layer is plain JSON: read as a map (never special-cased), its string is the layer below.
    let layer: serde_json::Map<String, Value> = serde_json::from_str(&nest(1)).unwrap();
    assert_eq!(
        layer.get(TOKEN).and_then(Value::as_str),
        Some(format!("{}1{}", "[".repeat(BRACKETS), "]".repeat(BRACKETS)).as_str())
    );
    assert_eq!(
        deepest(|t| t.len() <= nest(3).len()),
        (3, nest(3)),
        "the deepest input within a bound"
    );
}
