// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reads the function paths named by `pl_bench::benches!` invocations in a `benches/cases.rs`.

use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, Token};

/// Bench paths in `source`, whitespace removed (`pl_x::f`, `pl_x::g::<u8>`), in file order.
pub fn bench_paths(source: &str) -> Result<Vec<String>, String> {
    let file = syn::parse_file(source).map_err(|e| format!("parsing cases.rs: {e}"))?;
    let mut paths = Vec::new();
    for item in &file.items {
        collect(item.to_token_stream(), &mut paths)?;
    }
    Ok(paths)
}

fn collect(tokens: TokenStream, paths: &mut Vec<String>) -> Result<(), String> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < tokens.len() {
        if let TokenTree::Ident(ident) = &tokens[i]
            && ident == "benches"
            && let Some(TokenTree::Punct(bang)) = tokens.get(i + 1)
            && bang.as_char() == '!'
            && let Some(TokenTree::Group(body)) = tokens.get(i + 2)
        {
            let cases: Cases = syn::parse2(body.stream())
                .map_err(|e| format!("parsing benches! invocation: {e}"))?;
            if let Some(first) = cases.uncalled.into_iter().next() {
                return Err(first);
            }
            paths.extend(cases.paths);
            i += 3;
            continue;
        }
        if let TokenTree::Group(group) = &tokens[i] {
            collect(group.stream(), paths)?;
        }
        i += 1;
    }
    Ok(())
}

/// The tokens after the top-level `run:` key of a case body (the `setup:` expression is skipped).
fn run_body(body: &TokenStream) -> Option<TokenStream> {
    let tokens: Vec<TokenTree> = body.clone().into_iter().collect();
    let at = tokens.windows(2).position(|pair| {
        matches!(&pair[0], TokenTree::Ident(i) if i == "run")
            && matches!(&pair[1], TokenTree::Punct(p) if p.as_char() == ':')
    })?;
    Some(tokens[at + 2..].iter().cloned().collect())
}

/// Token text with all whitespace removed.
fn compact(tokens: &TokenStream) -> String {
    tokens
        .to_string()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// `a::b::<T>::c` becomes `a::b::c`: instantiations do not change which function is named.
fn without_generics(path: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut rest = path;
    while let Some(c) = rest.chars().next() {
        if depth == 0 && rest.starts_with("::<") {
            depth = 1;
            rest = &rest[3..];
            continue;
        }
        match c {
            '<' if depth > 0 => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// True when `run` mentions the full `declared` path as a whole path (not a prefix of a longer
/// name, not the tail of a longer module path), ignoring generic arguments on either side.
fn calls(run: &str, declared: &str) -> bool {
    let run = without_generics(run);
    let declared = without_generics(declared);
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    run.match_indices(&declared).any(|(at, hit)| {
        let before = run[..at].chars().next_back();
        let after = run[at + hit.len()..].chars().next();
        !before.is_some_and(|c| is_ident(c) || c == ':') && !after.is_some_and(is_ident)
    })
}

/// `[$]harness; (id => path { .. })*`
struct Cases {
    paths: Vec<String>,
    /// Errors for cases whose `run:` body never calls the declared function.
    uncalled: Vec<String>,
}

impl Parse for Cases {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(Token![$]) {
            input.parse::<Token![$]>()?;
        }
        input.parse::<Ident>()?;
        input.parse::<Token![;]>()?;
        let mut paths = Vec::new();
        let mut uncalled = Vec::new();
        while !input.is_empty() {
            let id: Ident = input.parse()?;
            input.parse::<Token![=>]>()?;
            let path: syn::Path = input.parse()?;
            let body;
            syn::braced!(body in input);
            let body: TokenStream = body.parse()?;
            let path = compact(&path.to_token_stream());
            if !run_body(&body).is_some_and(|run| calls(&compact(&run), &path)) {
                uncalled.push(format!(
                    "case {id} declares {path} but its run body does not call it"
                ));
            }
            paths.push(path);
        }
        Ok(Cases { paths, uncalled })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            bench_paths(src).unwrap(),
            vec!["pl_x::m::a", "pl_x::m::T::b"]
        );
    }

    #[test]
    fn keeps_turbofish_instantiations() {
        let src = "pl_bench::benches! { divan; g => pl_x::g::<u8> { setup: (), run: |u: ()| pl_x::g::<u8>() } }";
        assert_eq!(bench_paths(src).unwrap(), vec!["pl_x::g::<u8>"]);
    }

    #[test]
    fn file_without_benches_yields_nothing() {
        assert!(bench_paths("fn main() {}").unwrap().is_empty());
    }

    #[test]
    fn run_body_that_does_not_call_the_declared_fn_is_an_error() {
        let src = "pl_bench::benches! { divan; a => pl_x::m::a { setup: (), run: |u: ()| pl_x::m::other() } }";
        assert_eq!(
            bench_paths(src).unwrap_err(),
            "case a declares pl_x::m::a but its run body does not call it"
        );
    }

    #[test]
    fn run_body_naming_only_a_prefix_or_longer_name_does_not_count() {
        let longer = "pl_bench::benches! { divan; a => pl_x::m::a { setup: (), run: |u: ()| pl_x::m::ab() } }";
        assert!(
            bench_paths(longer)
                .unwrap_err()
                .starts_with("case a declares")
        );
        let other_module = "pl_bench::benches! { divan; a => pl_x::m::a { setup: (), run: |u: ()| pl_x::n::m::a() } }";
        assert!(
            bench_paths(other_module)
                .unwrap_err()
                .starts_with("case a declares")
        );
    }

    #[test]
    fn run_body_may_call_a_generic_fn_with_or_without_turbofish() {
        let src = "pl_bench::benches! { divan; g => pl_x::g::<u8> { setup: (), run: |u: ()| pl_x::g(1u8) } h => pl_x::h { setup: (), run: |u: ()| pl_x::h::<u8>(1) } }";
        assert_eq!(bench_paths(src).unwrap(), vec!["pl_x::g::<u8>", "pl_x::h"]);
    }

    #[test]
    fn a_path_only_in_setup_does_not_count() {
        let src =
            "pl_bench::benches! { divan; a => pl_x::a { setup: pl_x::a(), run: |u: ()| () } }";
        assert!(bench_paths(src).unwrap_err().starts_with("case a declares"));
    }

    #[test]
    fn malformed_case_is_an_error() {
        let src = "pl_bench::benches! { divan; a pl_x::a { } }";
        assert!(
            bench_paths(src)
                .unwrap_err()
                .starts_with("parsing benches! invocation:")
        );
    }
}
