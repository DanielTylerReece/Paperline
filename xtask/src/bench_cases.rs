// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reads the benchmark cases in a crate's `benches/cases.rs` and checks that each harness file
//! (`benches/divan.rs`, `benches/gungraun.rs`) includes and expands them.
//!
//! `cases.rs` may contain only `macro_rules! cases`, defined once, with exactly one rule,
//! `($h:ident) => { pl_bench::benches! { $h; .. } }` (that exact path, so a local `benches` macro
//! cannot stand in), and no `cfg`/`cfg_attr` on the macro or the file. Cases behind another macro,
//! a rule that never matches, a `cfg` or a shadowing item are therefore never counted. A harness
//! file must contain `include!("cases.rs");` and `cases!(<harness>);` once each at its top level
//! without `cfg`/`cfg_attr`; besides those it may hold only inner attributes, `use` items without
//! `as`, a `#[global_allocator]` static and `fn main` (anything else could shadow the crate or
//! the macros the cases name).
//!
//! A case `id => path { setup: .., run: |arg: Ty| body }`, optionally followed by
//! `worker: "<glob>"` (a string literal: `pl_bench::benches!` also collects that function on
//! another thread), declares `path`. `Ty` is any type, so a
//! case that borrows its input (`&T`, `&mut T` in `pl_bench::benches!`) reads like one that owns
//! it. `body` may not define items (`mod`, `fn`, `use`, `impl`, `extern`, `macro_rules`), so a
//! path in it cannot be bent to a local item. Its calls are the paths in `body` that are called
//! right where they are written (`p(..)`), read from identifier and punctuation tokens only: string
//! literals, macro invocations (`stringify!(..)`, `format!(..)`) and paths that are only named do
//! not count.
//!
//! Residuals a token check cannot catch: a call that never runs, in a branch never taken
//! (`if false { pl_x::f() }`) or in a closure never called (`let _ = || pl_x::f();`). Nested
//! functions, which might never be called either, are rejected as items. A glob `use` in a harness
//! file that imports a module named like the crate is not detected.

use crate::public_fns::is_keyword;
use proc_macro2::{Delimiter, Group, Spacing, TokenStream, TokenTree};
use quote::ToTokens;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream, Parser};
use syn::{Attribute, Ident, Item, Token, UseTree};

/// One benchmark case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    /// The case identifier (`id` in `id => path { .. }`).
    pub id: String,
    /// The declared path as written, whitespace removed (`pl_x::g::<u8>`).
    pub path_text: String,
    /// The declared path's segments, generic arguments dropped.
    pub path: Vec<String>,
    /// Paths called in the run body, generic arguments dropped, in order.
    pub calls: Vec<Vec<String>>,
}

const SHAPE: &str = "cases.rs: `macro_rules! cases` must be exactly `($h:ident) => { pl_bench::benches! { $h; .. } }`";

/// The cases of a `cases.rs`, in file order.
pub fn cases(source: &str) -> Result<Vec<Case>, String> {
    let file = syn::parse_file(source).map_err(|e| format!("parsing cases.rs: {e}"))?;
    if has_cfg(&file.attrs) {
        return Err("cases.rs: `cfg`/`cfg_attr` on the file is not allowed".to_owned());
    }
    let mut found = None;
    for item in &file.items {
        let Item::Macro(m) = item else {
            return Err("cases.rs may contain only `macro_rules! cases`".to_owned());
        };
        if !m.mac.path.is_ident("macro_rules") || m.ident.as_ref().is_none_or(|i| i != "cases") {
            return Err("cases.rs may contain only `macro_rules! cases`".to_owned());
        }
        if found.is_some() {
            return Err("cases.rs defines `macro_rules! cases` more than once".to_owned());
        }
        if has_cfg(&m.attrs) {
            return Err(
                "cases.rs: `cfg`/`cfg_attr` on `macro_rules! cases` is not allowed".to_owned(),
            );
        }
        found = Some(m.mac.tokens.clone());
    }
    let tokens = found.ok_or("cases.rs defines no `macro_rules! cases`")?;
    let (metavar, body) = rule.parse2(tokens).map_err(|e| format!("{SHAPE}: {e}"))?;
    let list: CaseList =
        syn::parse2(body).map_err(|e| format!("parsing benches! invocation: {e}"))?;
    if list.harness != metavar {
        return Err(format!(
            "cases.rs: `benches!` must take the harness `${metavar}`, not `${}`",
            list.harness
        ));
    }
    Ok(list.cases)
}

/// The benchmark ids gungraun prints for the cases of a `cases.rs`, in file order:
/// `<bench target>::<group>::<function> <bench id>`. `pl_bench::benches!` (crates/pl-bench) makes
/// each case `id` a `#[bench::case(..)] fn id` in `library_benchmark_group!(name = benches, ..)`,
/// and the harness is the bench target `gungraun` (`benches/gungraun.rs`), so a case `id` prints
/// as `gungraun::benches::id case`. `scripts/bench-gate.sh` compares these with the headers each
/// run prints.
pub fn gungraun_ids(source: &str) -> Result<Vec<String>, String> {
    Ok(cases(source)?
        .into_iter()
        .map(|case| format!("gungraun::benches::{} case", case.id))
        .collect())
}

/// Checks that a harness file includes `cases.rs` and expands it for `harness`.
pub fn check_harness(source: &str, harness: &str) -> Result<(), String> {
    let file = syn::parse_file(source).map_err(|e| format!("parsing: {e}"))?;
    if has_cfg(&file.attrs) {
        return Err("`cfg`/`cfg_attr` on the file is not allowed".to_owned());
    }
    let (mut includes, mut invocations) = (0, 0);
    for item in &file.items {
        let tokens = |m: &syn::ItemMacro| m.mac.tokens.clone().into_iter().collect::<Vec<_>>();
        let include = |m: &syn::ItemMacro| {
            m.mac.path.is_ident("include")
                && matches!(tokens(m).as_slice(), [TokenTree::Literal(l)] if l.to_string() == "\"cases.rs\"")
        };
        let invocation = |m: &syn::ItemMacro| {
            m.mac.path.is_ident("cases")
                && matches!(tokens(m).as_slice(), [TokenTree::Ident(i)] if i == harness)
        };
        let allowed = match item {
            Item::Use(u) => !renames(&u.tree),
            Item::Static(s) => s
                .attrs
                .iter()
                .any(|a| a.path().is_ident("global_allocator")),
            Item::Fn(f) => f.sig.ident == "main",
            Item::Macro(m) => m.ident.is_none() && (include(m) || invocation(m)),
            _ => false,
        };
        if !allowed {
            return Err(format!(
                "may contain only inner attributes, `use` items without `as`, a `#[global_allocator]` static, `fn main`, `include!(\"cases.rs\");` and `cases!({harness});`"
            ));
        }
        if let Item::Macro(m) = item
            && !has_cfg(&m.attrs)
        {
            includes += usize::from(include(m));
            invocations += usize::from(invocation(m));
        }
    }
    if includes == 1 && invocations == 1 {
        Ok(())
    } else {
        Err(format!(
            "must contain `include!(\"cases.rs\");` and `cases!({harness});` once each at the top level, without `cfg`"
        ))
    }
}

fn has_cfg(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
}

/// True when a `use` tree renames anything (`a as b`).
fn renames(tree: &UseTree) -> bool {
    match tree {
        UseTree::Path(p) => renames(&p.tree),
        UseTree::Group(g) => g.items.iter().any(renames),
        UseTree::Rename(_) => true,
        UseTree::Name(_) | UseTree::Glob(_) => false,
    }
}

/// Item keywords a run body may not contain.
const ITEM_KEYWORDS: [&str; 6] = ["mod", "fn", "use", "impl", "extern", "macro_rules"];

/// True when `tokens` contain an item keyword at any depth.
fn defines_items(tokens: TokenStream) -> bool {
    tokens.into_iter().any(|tree| match tree {
        TokenTree::Ident(id) => ITEM_KEYWORDS.iter().any(|k| id == k),
        TokenTree::Group(g) => defines_items(g.stream()),
        _ => false,
    })
}

/// The single `macro_rules!` rule: returns its metavariable and the `benches!` body.
fn rule(input: ParseStream) -> syn::Result<(Ident, TokenStream)> {
    let matcher: Group = input.parse()?;
    let metavar = (|m: ParseStream| {
        m.parse::<Token![$]>()?;
        let name = m.call(Ident::parse_any)?;
        m.parse::<Token![:]>()?;
        let fragment: Ident = m.parse()?;
        if fragment != "ident" {
            return Err(syn::Error::new(
                fragment.span(),
                "the fragment must be `ident`",
            ));
        }
        Ok(name)
    })
    .parse2(matcher.stream())?;
    input.parse::<Token![=>]>()?;
    let transcriber: Group = input.parse()?;
    input.parse::<Option<Token![;]>>()?;
    if !input.is_empty() {
        return Err(input.error("only one rule is allowed"));
    }
    let body = (|t: ParseStream| {
        let path = t.call(syn::Path::parse_mod_style)?;
        let exact = path.leading_colon.is_none()
            && path.segments.len() == 2
            && path.segments[0].ident == "pl_bench"
            && path.segments[1].ident == "benches";
        if !exact {
            return Err(syn::Error::new_spanned(
                &path,
                "expected `pl_bench::benches!`",
            ));
        }
        t.parse::<Token![!]>()?;
        let group: Group = t.parse()?;
        t.parse::<Option<Token![;]>>()?;
        if !t.is_empty() {
            return Err(t.error("nothing may follow the `benches!` invocation"));
        }
        Ok(group.stream())
    })
    .parse2(transcriber.stream())?;
    Ok((metavar, body))
}

/// `$harness; (id => path { setup: expr, run: |arg: Ty| expr [,] })*`
struct CaseList {
    harness: Ident,
    cases: Vec<Case>,
}

impl Parse for CaseList {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse::<Token![$]>()?;
        let harness = input.call(Ident::parse_any)?;
        input.parse::<Token![;]>()?;
        let mut cases = Vec::new();
        while !input.is_empty() {
            let id: Ident = input.parse()?;
            input.parse::<Token![=>]>()?;
            let path: syn::Path = input.parse()?;
            let content;
            syn::braced!(content in input);
            let run = run_body(&content)?;
            if defines_items(run.clone()) {
                return Err(syn::Error::new(
                    id.span(),
                    format!(
                        "case {id}: the run body may not define items (`mod`, `fn`, `use`, `impl`, `extern`, `macro_rules`)"
                    ),
                ));
            }
            cases.push(Case {
                id: id.to_string(),
                path_text: path
                    .to_token_stream()
                    .to_string()
                    .split_whitespace()
                    .collect(),
                path: path.segments.iter().map(|s| s.ident.to_string()).collect(),
                calls: calls(run),
            });
        }
        Ok(CaseList { harness, cases })
    }
}

/// Parses `setup: expr, run: |arg: Ty| body [,]` and returns the tokens of `body`.
fn run_body(input: ParseStream) -> syn::Result<TokenStream> {
    keyword(input, "setup")?;
    input.parse::<Token![:]>()?;
    input.parse::<syn::Expr>()?;
    input.parse::<Token![,]>()?;
    keyword(input, "run")?;
    input.parse::<Token![:]>()?;
    input.parse::<Token![|]>()?;
    input.parse::<Ident>()?;
    input.parse::<Token![:]>()?;
    input.parse::<syn::Type>()?;
    input.parse::<Token![|]>()?;
    let body: syn::Expr = input.parse()?;
    input.parse::<Option<Token![,]>>()?;
    // `worker: "<glob>"` (pl_bench::benches!: also collect a function that runs on another
    // thread): a string literal, nothing a call could hide in.
    if !input.is_empty() && input.peek(Ident) {
        keyword(input, "worker")?;
        input.parse::<Token![:]>()?;
        input.parse::<syn::LitStr>()?;
        input.parse::<Option<Token![,]>>()?;
    }
    if !input.is_empty() {
        return Err(input.error("unexpected tokens after the run body"));
    }
    Ok(body.to_token_stream())
}

fn keyword(input: ParseStream, word: &str) -> syn::Result<()> {
    let ident: Ident = input.parse()?;
    if ident == word {
        Ok(())
    } else {
        Err(syn::Error::new(ident.span(), format!("expected `{word}`")))
    }
}

/// Every path called in `tokens` (`p(..)`), generic arguments dropped. Literals and the
/// arguments of macro invocations are skipped.
fn calls(tokens: TokenStream) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    collect_calls(tokens, &mut out);
    out
}

fn collect_calls(tokens: TokenStream, out: &mut Vec<Vec<String>>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let Some((segs, end)) = path_at(&trees, i) {
            let keyword = segs.len() == 1 && is_keyword(&segs[0]);
            let bang = matches!(trees.get(end), Some(TokenTree::Punct(p)) if p.as_char() == '!');
            if bang && !keyword && matches!(trees.get(end + 1), Some(TokenTree::Group(_))) {
                i = end + 2;
                continue;
            }
            if matches!(trees.get(end), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
            {
                out.push(segs);
            }
            i = end;
            continue;
        }
        if let TokenTree::Group(g) = &trees[i] {
            collect_calls(g.stream(), out);
        }
        i += 1;
    }
}

/// A path (`a::b::<T>::c`, optionally `::`-prefixed) starting at `start`: its identifier
/// segments and the index just after it.
fn path_at(trees: &[TokenTree], start: usize) -> Option<(Vec<String>, usize)> {
    let mut j = start;
    if is_path_sep(trees, j) {
        j += 2;
    }
    let mut segs = Vec::new();
    while let Some(TokenTree::Ident(ident)) = trees.get(j) {
        segs.push(ident.to_string());
        j += 1;
        if !is_path_sep(trees, j) {
            break;
        }
        j += 2;
        if matches!(trees.get(j), Some(TokenTree::Punct(p)) if p.as_char() == '<') {
            j = skip_generics(trees, j);
            if !is_path_sep(trees, j) {
                break;
            }
            j += 2;
        }
    }
    (!segs.is_empty()).then_some((segs, j))
}

fn is_path_sep(trees: &[TokenTree], j: usize) -> bool {
    matches!(trees.get(j), Some(TokenTree::Punct(p)) if p.as_char() == ':' && p.spacing() == Spacing::Joint)
        && matches!(trees.get(j + 1), Some(TokenTree::Punct(p)) if p.as_char() == ':')
}

/// The index after the `>` closing the `<` at `start` (`->` inside does not close it).
fn skip_generics(trees: &[TokenTree], start: usize) -> usize {
    let mut depth = 0usize;
    for j in start..trees.len() {
        let TokenTree::Punct(p) = &trees[j] else {
            continue;
        };
        let arrow = j > start
            && matches!(&trees[j - 1], TokenTree::Punct(q) if q.as_char() == '-' && q.spacing() == Spacing::Joint);
        match p.as_char() {
            '<' => depth += 1,
            '>' if !arrow => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return j + 1;
                }
            }
            _ => {}
        }
    }
    trees.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A valid `cases.rs` around `body` (the cases after `$harness;`).
    fn wrap(body: &str) -> String {
        format!(
            "macro_rules! cases {{\n    ($harness:ident) => {{\n        pl_bench::benches! {{ $harness;\n {body}\n }}\n    }};\n}}\n"
        )
    }

    fn segs(path: &str) -> Vec<String> {
        path.split("::").map(str::to_owned).collect()
    }

    fn calls(body: &str) -> Vec<Vec<String>> {
        cases(&wrap(body)).unwrap().remove(0).calls
    }

    #[test]
    fn an_empty_case_list_is_valid() {
        let source = "macro_rules! cases { ($h:ident) => { pl_bench::benches! { $h; } }; }";
        assert_eq!(cases(source).unwrap(), Vec::<Case>::new());
    }

    #[test]
    fn reads_paths_inside_a_macro_rules_wrapper() {
        let src = r#"
            macro_rules! cases {
                ($harness:ident) => {
                    pl_bench::benches! { $harness;
                        a => pl_x::m::a { setup: (), run: |u: ()| pl_x::m::a() }
                        b => pl_x::m::T::b { setup: 1u8, run: |v: u8| pl_x::m::T::b(v) }
                    }
                };
            }
        "#;
        let found = cases(src).unwrap();
        let paths: Vec<&str> = found.iter().map(|c| c.path_text.as_str()).collect();
        assert_eq!(paths, vec!["pl_x::m::a", "pl_x::m::T::b"]);
        assert_eq!(found[1].id, "b");
        assert_eq!(found[1].path, segs("pl_x::m::T::b"));
        assert_eq!(found[1].calls, vec![segs("pl_x::m::T::b")]);
    }

    #[test]
    fn keeps_turbofish_instantiations() {
        let found = cases(&wrap(
            "g => pl_x::g::<u8> { setup: (), run: |u: ()| pl_x::g::<u8>() }",
        ))
        .unwrap();
        assert_eq!(found[0].path_text, "pl_x::g::<u8>");
        assert_eq!(found[0].path, segs("pl_x::g"));
        assert_eq!(found[0].calls, vec![segs("pl_x::g")]);
    }

    #[test]
    fn reads_every_input_form_of_the_run_closure() {
        // `pl_bench::benches!` borrows the setup value for `&T` and `&mut T`, and takes it by
        // value for `T` and for a reference with a named lifetime (`&'static T`).
        let found = cases(&wrap(
            "r => pl_x::r { setup: vec![1u8], run: |v: &Vec<u8>| pl_x::r(v) }\n\
             m => pl_x::T::m { setup: pl_x::T, run: |t: &mut pl_x::T| pl_x::T::m(t) }\n\
             s => pl_x::s { setup: &pl_x::S, run: |s: &'static pl_x::S| pl_x::s(s) }\n\
             o => pl_x::o { setup: vec![1u8], run: |v: Vec<u8>| pl_x::o(v) }\n\
             a => pl_x::a { setup: pl_bench::rt(), run: |rt: &tokio::runtime::Runtime| pl_bench::block_on(rt, pl_x::a()) }",
        ))
        .unwrap();
        let ids: Vec<&str> = found.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["r", "m", "s", "o", "a"]);
        assert_eq!(found[0].calls, vec![segs("pl_x::r")]);
        assert_eq!(found[1].calls, vec![segs("pl_x::T::m")]);
        assert_eq!(found[2].calls, vec![segs("pl_x::s")]);
        assert_eq!(found[3].calls, vec![segs("pl_x::o")]);
        assert_eq!(
            found[4].calls,
            vec![segs("pl_bench::block_on"), segs("pl_x::a")]
        );
    }

    #[test]
    fn reads_a_worker_glob_after_the_run_body() {
        let found = cases(&wrap(
            "w => pl_x::w { setup: pl_x::S, run: |s: &pl_x::S| pl_x::w(s), worker: \"*::pl_x::job*\" }\n\
             t => pl_x::t { setup: (), run: |u: ()| pl_x::t(), worker: \"*::job*\", }",
        ))
        .unwrap();
        let ids: Vec<&str> = found.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["w", "t"]);
        assert_eq!(found[0].calls, vec![segs("pl_x::w")], "the glob is no call");
        assert_eq!(found[1].calls, vec![segs("pl_x::t")]);
    }

    #[test]
    fn refuses_a_worker_that_is_not_a_string_literal_and_any_other_key() {
        for case in [
            "w => pl_x::w { setup: (), run: |u: ()| pl_x::w(), worker: pl_x::glob() }",
            "w => pl_x::w { setup: (), run: |u: ()| pl_x::w(), worker: 7 }",
            "w => pl_x::w { setup: (), run: |u: ()| pl_x::w(), teardown: \"x\" }",
            "w => pl_x::w { setup: (), run: |u: ()| pl_x::w(), worker: \"*a*\", worker: \"*b*\" }",
        ] {
            assert!(cases(&wrap(case)).is_err(), "{case}");
        }
    }

    #[test]
    fn file_without_a_cases_macro_is_an_error() {
        assert_eq!(
            cases("// SPDX-License-Identifier: AGPL-3.0-or-later\n").unwrap_err(),
            "cases.rs defines no `macro_rules! cases`"
        );
    }

    #[test]
    fn malformed_case_is_an_error() {
        assert!(
            cases(&wrap("a pl_x::a { }"))
                .unwrap_err()
                .starts_with("parsing benches! invocation:")
        );
    }

    #[test]
    fn records_only_paths_that_are_called_outside_literals_and_macros() {
        let found = calls(
            r#"a => pl_x::m::a { setup: (), run: |u: ()| {
                let _ = "pl_x::m::a()";
                let _ = stringify!(pl_x::m::a());
                let _ = format!("{:?}", pl_x::m::in_macro());
                let referenced = pl_x::m::b;
                pl_x::m::c(pl_x::m::d())
            } }"#,
        );
        assert_eq!(found, vec![segs("pl_x::m::c"), segs("pl_x::m::d")]);
    }

    #[test]
    fn setup_does_not_count_even_behind_a_run_label() {
        let found =
            calls("a => pl_x::a { setup: 'run: loop { break pl_x::a() }, run: |u: u8| () }");
        assert!(found.is_empty(), "{found:?}");
        let found = calls("a => pl_x::a { setup: pl_x::a(), run: |u: ()| () }");
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn keyword_followed_by_bang_is_not_a_macro() {
        let found = calls("a => pl_x::a { setup: (), run: |u: ()| if !(pl_x::a()) {} }");
        assert_eq!(found, vec![segs("pl_x::a")]);
    }

    #[test]
    fn cases_rs_may_contain_only_the_cases_macro() {
        let err = "cases.rs may contain only `macro_rules! cases`";
        let top =
            "pl_bench::benches! { divan; a => pl_x::a { setup: (), run: |u: ()| pl_x::a() } }";
        assert_eq!(cases(top).unwrap_err(), err);
        let good = wrap("a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }");
        for extra in [
            "macro_rules! never { () => { pl_bench::benches! { divan; } }; }",
            "macro_rules! benches { ($($t:tt)*) => {}; }",
            "mod pl_x { pub fn a() {} }",
            "use pl_x::Tr;",
            "fn helper() {}",
        ] {
            assert_eq!(
                cases(&format!("{good}{extra}\n")).unwrap_err(),
                err,
                "{extra}"
            );
            assert_eq!(
                cases(&format!("{extra}\n{good}")).unwrap_err(),
                err,
                "{extra}"
            );
        }
    }

    #[test]
    fn run_body_may_not_define_items() {
        for body in [
            "{ mod pl_x { pub fn a() {} } pl_x::a() }",
            "{ fn a() {} pl_x::a() }",
            "{ use pl_x::a as b; b() }",
            "{ struct X; impl X {} pl_x::a() }",
            "{ unsafe extern \"C\" { fn a(); } pl_x::a() }",
            "{ macro_rules! m { () => {} } pl_x::a() }",
            "(|| { mod inner {} })()",
        ] {
            let err = cases(&wrap(&format!(
                "a => pl_x::a {{ setup: (), run: |u: ()| {body} }}"
            )))
            .unwrap_err();
            assert!(
                err.contains(
                    "case a: the run body may not define items (`mod`, `fn`, `use`, `impl`, `extern`, `macro_rules`)"
                ),
                "{body}\n{err}"
            );
        }
    }

    #[test]
    fn cfg_on_the_cases_macro_or_file_is_an_error() {
        let body = "a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }";
        for prefix in ["#[cfg(any())]\n", "#[cfg_attr(unix, cfg(any()))]\n"] {
            assert_eq!(
                cases(&format!("{prefix}{}", wrap(body))).unwrap_err(),
                "cases.rs: `cfg`/`cfg_attr` on `macro_rules! cases` is not allowed"
            );
        }
        assert_eq!(
            cases(&format!("#![cfg(any())]\n{}", wrap(body))).unwrap_err(),
            "cases.rs: `cfg`/`cfg_attr` on the file is not allowed"
        );
    }

    #[test]
    fn cases_macro_must_be_one_ident_rule_expanding_to_benches_only() {
        let case = "a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }";
        let bad = [
            format!(
                "macro_rules! cases {{ (never) => {{ pl_bench::benches! {{ $h; {case} }} }}; ($h:ident) => {{}}; }}"
            ),
            format!(
                "macro_rules! cases {{ ($h:ident) => {{ pl_bench::benches! {{ $h; {case} }} }}; ($h:ident) => {{}}; }}"
            ),
            format!(
                "macro_rules! cases {{ ($h:tt) => {{ pl_bench::benches! {{ $h; {case} }} }}; }}"
            ),
            format!(
                "macro_rules! cases {{ ($h:ident) => {{ #[cfg(any())] pl_bench::benches! {{ $h; {case} }} }}; }}"
            ),
            format!(
                "macro_rules! cases {{ ($h:ident) => {{ mod m {{ pl_bench::benches! {{ $h; {case} }} }} }}; }}"
            ),
            format!(
                "macro_rules! cases {{ ($h:ident) => {{ pl_bench::benches! {{ $h; {case} }} fn extra() {{}} }}; }}"
            ),
            format!(
                "macro_rules! cases {{ ($h:ident) => {{ pl_bench::not_benches! {{ $h; {case} }} }}; }}"
            ),
            format!("macro_rules! cases {{ ($h:ident) => {{ benches! {{ $h; {case} }} }}; }}"),
            format!(
                "macro_rules! cases {{ ($h:ident) => {{ ::pl_bench::benches! {{ $h; {case} }} }}; }}"
            ),
            format!(
                "macro_rules! cases {{ ($h:ident) => {{ other::benches! {{ $h; {case} }} }}; }}"
            ),
        ];
        for src in &bad {
            let err = cases(src).unwrap_err();
            assert!(
                err.starts_with("cases.rs: `macro_rules! cases` must be exactly `($h:ident) => { pl_bench::benches! { $h; .. } }`"),
                "{src}\n{err}"
            );
        }
        let other_harness = format!(
            "macro_rules! cases {{ ($h:ident) => {{ pl_bench::benches! {{ $other; {case} }} }}; }}"
        );
        assert!(
            cases(&other_harness)
                .unwrap_err()
                .contains("`benches!` must take the harness `$h`")
        );
    }

    #[test]
    fn cases_macro_defined_twice_is_an_error() {
        let one = wrap("a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }");
        assert_eq!(
            cases(&format!("{one}{one}")).unwrap_err(),
            "cases.rs defines `macro_rules! cases` more than once"
        );
    }

    #[test]
    fn harness_file_must_include_and_expand_the_cases() {
        let good = "#![allow(missing_docs)]\nuse gungraun::prelude::*;\n#[global_allocator]\nstatic A: u8 = 0;\ninclude!(\"cases.rs\");\ncases!(divan);\nfn main() {}\n";
        assert_eq!(check_harness(good, "divan"), Ok(()));
        let missing = "must contain `include!(\"cases.rs\");` and `cases!(divan);` once each at the top level, without `cfg`";
        for bad in [
            "cases!(divan);\n",
            "include!(\"cases.rs\");\n",
            "include!(\"cases.rs\");\n#[cfg(any())]\ncases!(divan);\n",
            "#[cfg_attr(unix, cfg(any()))]\ninclude!(\"cases.rs\");\ncases!(divan);\n",
            "include!(\"cases.rs\");\ncases!(divan);\ncases!(divan);\n",
            "include!(\"cases.rs\");\nfn main() { cases!(divan); }\n",
        ] {
            assert_eq!(check_harness(bad, "divan").unwrap_err(), missing, "{bad}");
        }
        assert_eq!(
            check_harness(&format!("#![cfg(any())]\n{good}"), "divan").unwrap_err(),
            "`cfg`/`cfg_attr` on the file is not allowed"
        );
        let whitelist = "may contain only inner attributes, `use` items without `as`, a `#[global_allocator]` static, `fn main`, `include!(\"cases.rs\");` and `cases!(divan);`";
        for item in [
            "#[allow(non_camel_case_types)]\nstruct pl_x;\nimpl pl_x { fn a() {} }",
            "macro_rules! cases { ($h:ident) => {}; }",
            "macro_rules! helper { () => {}; }",
            "mod pl_x { pub fn a() {} }",
            "extern crate pl_bench as pl_x;",
            "use other::thing as pl_x;",
            "use other::{a, b as pl_x};",
            "static NOT_AN_ALLOCATOR: u8 = 0;",
            "const C: u8 = 0;",
            "fn helper() {}",
            "trait T {}",
            "include!(\"other.rs\");",
            "cases!(gungraun);",
        ] {
            assert_eq!(
                check_harness(&format!("{good}{item}\n"), "divan").unwrap_err(),
                whitelist,
                "{item}"
            );
        }
    }
}
