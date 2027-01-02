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
//! The list may start with one `group_setup: <expr>;`, then one `group_teardown: <expr>;`, which
//! `pl_bench::benches!` makes the gungraun group's `setup` and `teardown`: they run natively, once,
//! before the first case and after the last, outside Valgrind, so nothing they call is measured and
//! the worker check below does not apply to them; their `include!`s are read like a setup's. They
//! are not cases, and they may stand nowhere else and in no other order (exit 2).
//!
//! A setup may pull an expression in from a file next to `cases.rs` with `include!("<file>")` (a
//! name in the same directory, no path separator): read through [`cases_in`], the setup checks
//! below see that file's code as the compiler does (included files may include others, at most
//! [`MAX_INCLUDE_DEPTH`] deep), and the file must parse as one expression. Without a directory
//! (`cases`, for tests) a setup with `include!` is refused. A run body may not use `include!` at all: its calls
//! must be read where they are written.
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
    /// The case's `worker:` glob, if it has one.
    pub worker: Option<String>,
}

const SHAPE: &str = "cases.rs: `macro_rules! cases` must be exactly `($h:ident) => { pl_bench::benches! { $h; .. } }`";

/// The cases of a `cases.rs`, in file order.
#[cfg(test)]
pub fn cases(source: &str) -> Result<Vec<Case>, String> {
    cases_in(source, None)
}

/// [`cases`] for a `cases.rs` read from directory `dir`: an `include!("<file>")` in a setup is read
/// from `dir` and checked with the setup (see the module documentation).
pub fn cases_in(source: &str, dir: Option<&std::path::Path>) -> Result<Vec<Case>, String> {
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
    // The group setup and teardown run natively, once, before and after the group (no Valgrind): no worker check
    // applies, but their includes must be readable expression files like a setup's.
    if let Some(group_setup) = list.group_setup {
        expand_includes(group_setup, dir, 0).map_err(|e| format!("group setup: {e}"))?;
    }
    if let Some(group_teardown) = list.group_teardown {
        expand_includes(group_teardown, dir, 0).map_err(|e| format!("group teardown: {e}"))?;
    }
    let mut setups = Vec::with_capacity(list.setups.len());
    for (id, setup) in list.setups {
        let setup = expand_includes(setup, dir, 0).map_err(|e| format!("case {id}: {e}"))?;
        setups.push((id, setup));
    }
    check_worker_setups(&list.cases, &setups).map_err(|e| e.to_string())?;
    Ok(list.cases)
}

/// How deep included files may include others.
pub const MAX_INCLUDE_DEPTH: u8 = 4;

/// The file an `include!(..)` at `trees[i]` names (`include`, `!`, then a group holding one string
/// literal), if one starts there.
fn include_at(trees: &[TokenTree], i: usize) -> Option<Result<String, String>> {
    let TokenTree::Ident(id) = trees.get(i)? else {
        return None;
    };
    let bang = matches!(trees.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!');
    let Some(TokenTree::Group(args)) = trees.get(i + 2) else {
        return None;
    };
    if id != "include" || !bang {
        return None;
    }
    Some(
        syn::parse2::<syn::LitStr>(args.stream())
            .map(|lit| lit.value())
            .map_err(|_| "`include!` must name its file with one string literal".to_owned()),
    )
}

/// True when `tokens` hold an `include!(..)` at any depth.
fn has_include(tokens: TokenStream) -> bool {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    (0..trees.len()).any(|i| {
        include_at(&trees, i).is_some()
            || matches!(&trees[i], TokenTree::Group(g) if has_include(g.stream()))
    })
}

/// `tokens` with every `include!("<file>")` replaced by the file's code in parentheses (read from
/// `dir`, which `cases` does not have: then an `include!` is an error). The name must be a plain
/// file name in `dir`, and the file must parse as one expression.
fn expand_includes(
    tokens: TokenStream,
    dir: Option<&std::path::Path>,
    depth: u8,
) -> Result<TokenStream, String> {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut out = TokenStream::new();
    let mut i = 0;
    while i < trees.len() {
        if let Some(name) = include_at(&trees, i) {
            let name = name?;
            let Some(dir) = dir else {
                return Err(format!(
                    "`include!(\"{name}\")` in a setup: read cases.rs with its directory (cases_in)"
                ));
            };
            if depth >= MAX_INCLUDE_DEPTH {
                return Err(format!(
                    "`include!(\"{name}\")`: includes nest more than {MAX_INCLUDE_DEPTH} deep"
                ));
            }
            if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
                return Err(format!(
                    "`include!(\"{name}\")`: name a file next to cases.rs (no path separator)"
                ));
            }
            let path = dir.join(&name);
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("`include!(\"{name}\")`: {}: {e}", path.display()))?;
            let code: TokenStream = text
                .parse()
                .map_err(|e| format!("`include!(\"{name}\")`: {e}"))?;
            let code = expand_includes(code, Some(dir), depth + 1)?;
            syn::parse2::<syn::Expr>(code.clone()).map_err(|e| {
                format!("`include!(\"{name}\")`: the file must be one expression: {e}")
            })?;
            out.extend([TokenTree::Group(Group::new(Delimiter::Parenthesis, code))]);
            i += 3;
            continue;
        }
        match &trees[i] {
            TokenTree::Group(g) => {
                let mut inner = Group::new(g.delimiter(), expand_includes(g.stream(), dir, depth)?);
                inner.set_span(g.span());
                out.extend([TokenTree::Group(inner)]);
            }
            other => out.extend([other.clone()]),
        }
        i += 1;
    }
    Ok(out)
}

/// The benchmark ids gungraun prints for the cases of a `cases.rs`, in file order:
/// `<bench target>::<group>::<function> <bench id>`. `pl_bench::benches!` (crates/pl-bench) makes
/// each case `id` a `#[bench::case(..)] fn id` in `library_benchmark_group!(name = benches, ..)`,
/// and the harness is the bench target `gungraun` (`benches/gungraun.rs`), so a case `id` prints
/// as `gungraun::benches::id case`. `scripts/bench-gate.sh` compares these with the headers each
/// run prints.
pub fn gungraun_ids(source: &str, dir: Option<&std::path::Path>) -> Result<Vec<String>, String> {
    Ok(cases_in(source, dir)?
        .into_iter()
        .map(|case| format!("gungraun::benches::{} case", case.id))
        .collect())
}

/// How often each `worker:` case's function ran in the case's last gungraun run: the `calls=`
/// of every call to a function the glob matches, summed over the case's Callgrind output files
/// (`<benches_dir>/<id>.case/callgrind.<id>.case*.out`, one per thread; earlier runs' `.old`
/// files are skipped). A run with `--save-baseline=<name>` writes `*.out.base@<name>` files
/// instead; `saved_baseline: Some(name)` reads those. `pl_bench::benches!` counts every call of a
/// worker function, so a case must run it exactly once, for the job its body causes. Returns
/// `(id, glob, calls)` for every `worker:` case of `source`, in order; a case without output is
/// an error.
pub fn worker_calls(
    source: &str,
    source_dir: Option<&std::path::Path>,
    benches_dir: &std::path::Path,
    saved_baseline: Option<&str>,
) -> Result<Vec<(String, String, u64)>, String> {
    let suffix = match saved_baseline {
        Some(name) => format!(".out.base@{name}"),
        None => ".out".to_owned(),
    };
    let mut out = Vec::new();
    for case in cases_in(source, source_dir)? {
        let Some(glob) = case.worker else { continue };
        let dir = benches_dir.join(format!("{}.case", case.id));
        let prefix = format!("callgrind.{}.case", case.id);
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| format!("case {}: {}: {e}", case.id, dir.display()))?;
        let mut files = 0usize;
        let mut calls = 0u64;
        for entry in entries {
            let path = entry.map_err(|e| format!("case {}: {e}", case.id))?.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if !(name.starts_with(&prefix) && name.ends_with(&suffix)) {
                continue;
            }
            files += 1;
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("case {}: {}: {e}", case.id, path.display()))?;
            calls += calls_to(&text, &glob)
                .map_err(|e| format!("case {}: {}: {e}", case.id, path.display()))?;
        }
        if files == 0 {
            return Err(format!(
                "case {}: no Callgrind output in {}",
                case.id,
                dir.display()
            ));
        }
        out.push((case.id, glob, calls));
    }
    Ok(out)
}

/// The summed `calls=` of the calls to functions matching `glob` in one Callgrind output file
/// (`cfn=<callee>` and then `calls=<count> <position>`; names uncompressed, as gungraun writes
/// them, or `(<n>) <name>` where a name is first given).
fn calls_to(text: &str, glob: &str) -> Result<u64, String> {
    let mut callee_matches = false;
    let mut total = 0u64;
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("cfn=") {
            let name = match name
                .strip_prefix('(')
                .and_then(|rest| rest.split_once(") "))
            {
                Some((_, named)) => named,
                None => name,
            };
            callee_matches = glob_matches(glob, name);
        } else if let Some(rest) = line.strip_prefix("calls=") {
            if callee_matches {
                let count = rest.split_whitespace().next().unwrap_or_default();
                total += count
                    .parse::<u64>()
                    .map_err(|_| format!("unreadable `calls={rest}`"))?;
            }
            callee_matches = false;
        }
    }
    Ok(total)
}

/// Callgrind's glob: `*` matches any run of characters, `?` one character.
fn glob_matches(glob: &str, text: &str) -> bool {
    let (g, t): (Vec<char>, Vec<char>) = (glob.chars().collect(), text.chars().collect());
    let (mut gi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match g.get(gi) {
            Some('*') => {
                star = Some((gi, ti));
                gi += 1;
            }
            Some(&c) if c == '?' || c == t[ti] => {
                gi += 1;
                ti += 1;
            }
            _ => match star {
                Some((sg, st)) => {
                    gi = sg + 1;
                    ti = st + 1;
                    star = Some((sg, st + 1));
                }
                None => return false,
            },
        }
    }
    g[gi..].iter().all(|&c| c == '*')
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

/// `$harness; [group_setup: expr;] [group_teardown: expr;] (id => path { setup: expr, run: |arg: Ty|
/// expr [,] })*`
struct CaseList {
    harness: Ident,
    /// The group setup's and teardown's expressions, checked by `cases_in` once their `include!`s
    /// are read.
    group_setup: Option<TokenStream>,
    group_teardown: Option<TokenStream>,
    cases: Vec<Case>,
    /// Each case's setup, checked by `cases_in` once its `include!`s are read.
    setups: Vec<(Ident, TokenStream)>,
}

/// A group clause (`group_setup: expr;`) starts here: an identifier followed by `:` (a case is
/// `id => ..`).
fn at_clause(input: ParseStream) -> bool {
    input.peek(Ident) && input.peek2(Token![:])
}

/// The refusal of a group clause anywhere but at the head of the case list, in order, once each.
const GROUP_CLAUSES_FIRST: &str = "the group setup and teardown come first, before every case: `group_setup:` then `group_teardown:`, each at most once";

/// Reads the group clause `<name>: expr;` when the list continues with `name:`, nothing when it
/// continues with the other clause or a case; refuses any other clause name.
fn group_clause(input: ParseStream, name: &str) -> syn::Result<Option<TokenStream>> {
    if !at_clause(input) {
        return Ok(None);
    }
    let found: Ident = input.fork().parse()?;
    if found != "group_setup" && found != "group_teardown" {
        return Err(syn::Error::new(
            found.span(),
            format!(
                "expected `group_setup: <expr>;`, `group_teardown: <expr>;` or a case `<id> => <path> {{ .. }}`, found `{found}:`"
            ),
        ));
    }
    if found != name {
        return Ok(None);
    }
    input.parse::<Ident>()?;
    input.parse::<Token![:]>()?;
    let expr: syn::Expr = input.parse()?;
    input.parse::<Token![;]>()?;
    Ok(Some(expr.to_token_stream()))
}

impl Parse for CaseList {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse::<Token![$]>()?;
        let harness = input.call(Ident::parse_any)?;
        input.parse::<Token![;]>()?;
        let group_setup = group_clause(input, "group_setup")?;
        let group_teardown = group_clause(input, "group_teardown")?;
        if (group_setup.is_some() || group_teardown.is_some()) && input.is_empty() {
            return Err(input.error("a group setup or teardown needs at least one case after it"));
        }
        let mut cases = Vec::new();
        let mut setups = Vec::new();
        while !input.is_empty() {
            if at_clause(input) {
                return Err(input.error(GROUP_CLAUSES_FIRST));
            }
            let id: Ident = input.parse()?;
            input.parse::<Token![=>]>()?;
            let path: syn::Path = input.parse()?;
            let content;
            syn::braced!(content in input);
            let Parts { setup, run, worker } = run_body(&content)?;
            if has_include(run.clone()) {
                return Err(syn::Error::new(
                    id.span(),
                    format!(
                        "case {id}: the run body may not use `include!` (its calls must be read where they are written)"
                    ),
                ));
            }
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
                worker,
            });
            setups.push((id, setup));
        }
        Ok(CaseList {
            harness,
            group_setup,
            group_teardown,
            cases,
            setups,
        })
    }
}

/// One case's `{ .. }`, read.
struct Parts {
    setup: TokenStream,
    run: TokenStream,
    worker: Option<String>,
}

/// Refuses a `worker:` case whose `setup` calls (`f(..)`, `T::f(..)` or `x.f(..)`, anywhere in it,
/// macro arguments included) a function that a `worker:` case of the file benchmarks (the last
/// segment of its path). `pl_bench::benches!` counts every call of the worker function, so a
/// setup that runs one (typically copied from a case without `worker:`) inflates the case.
/// A call made through a helper function is not seen; the bench gate's `calls=` check is. The
/// setups come with their `include!`s read (`expand_includes`).
fn check_worker_setups(cases: &[Case], setups: &[(Ident, TokenStream)]) -> syn::Result<()> {
    let worked: Vec<&str> = cases
        .iter()
        .filter(|c| c.worker.is_some())
        .filter_map(|c| c.path.last().map(String::as_str))
        .collect();
    for (case, (id, setup)) in cases.iter().zip(setups) {
        if case.worker.is_none() {
            continue;
        }
        if let Some(f) = calls_any(setup.clone(), &worked) {
            return Err(syn::Error::new(
                id.span(),
                format!(
                    "case {id}: its setup calls `{f}`, which a worker: case benchmarks; every call of the worker function is counted, so write the data another way (SQL, say)"
                ),
            ));
        }
    }
    Ok(())
}

/// The first name of `names` called in `tokens` (an identifier right before a `( .. )` group),
/// looking into every group.
fn calls_any(tokens: TokenStream, names: &[&str]) -> Option<String> {
    let mut iter = tokens.into_iter().peekable();
    while let Some(tt) = iter.next() {
        match tt {
            TokenTree::Ident(id) => {
                let called = matches!(iter.peek(), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis);
                if called && names.iter().any(|n| id == n) {
                    return Some(id.to_string());
                }
            }
            TokenTree::Group(g) => {
                if let Some(f) = calls_any(g.stream(), names) {
                    return Some(f);
                }
            }
            _ => {}
        }
    }
    None
}

/// Checks a `worker:` glob's shape: `*::` and then a plain path (`a::b::f`) whose last segment is
/// the function's own name. A trailing `*` would also match functions nested in the job (a
/// closure, `f_x`), which switch Callgrind's collection off for their duration; spaces never
/// occur in a demangled Rust path.
fn check_worker_glob(glob: &syn::LitStr) -> syn::Result<String> {
    let value = glob.value();
    let ok = value.strip_prefix("*::").is_some_and(|path| {
        path.split("::").all(|segment| {
            let mut chars = segment.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    });
    if ok {
        Ok(value)
    } else {
        Err(syn::Error::new(
            glob.span(),
            format!(
                "worker glob `{value}`: write `*::` and then the function's path, ending in its name (`*::module::function`), with no other `*` and no spaces"
            ),
        ))
    }
}

/// Parses `setup: expr, run: |arg: Ty| body [, worker: "<glob>"] [,]`.
fn run_body(input: ParseStream) -> syn::Result<Parts> {
    keyword(input, "setup")?;
    input.parse::<Token![:]>()?;
    let setup: syn::Expr = input.parse()?;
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
    let mut worker = None;
    if !input.is_empty() && input.peek(Ident) {
        keyword(input, "worker")?;
        input.parse::<Token![:]>()?;
        worker = Some(check_worker_glob(&input.parse::<syn::LitStr>()?)?);
        input.parse::<Option<Token![,]>>()?;
    }
    if !input.is_empty() {
        return Err(input.error("unexpected tokens after the run body"));
    }
    Ok(Parts {
        setup: setup.to_token_stream(),
        run: body.to_token_stream(),
        worker,
    })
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
            "w => pl_x::w { setup: pl_x::S, run: |s: &pl_x::S| pl_x::w(s), worker: \"*::pl_x::job\" }\n\
             t => pl_x::t { setup: (), run: |u: ()| pl_x::t(), worker: \"*::job_2\", }\n\
             n => pl_x::n { setup: (), run: |u: ()| pl_x::n() }",
        ))
        .unwrap();
        let ids: Vec<&str> = found.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["w", "t", "n"]);
        assert_eq!(found[0].calls, vec![segs("pl_x::w")], "the glob is no call");
        assert_eq!(found[0].worker.as_deref(), Some("*::pl_x::job"));
        assert_eq!(found[1].worker.as_deref(), Some("*::job_2"));
        assert_eq!(found[2].worker, None);
    }

    #[test]
    fn refuses_a_worker_that_is_not_a_string_literal_and_any_other_key() {
        for case in [
            "w => pl_x::w { setup: (), run: |u: ()| pl_x::w(), worker: pl_x::glob() }",
            "w => pl_x::w { setup: (), run: |u: ()| pl_x::w(), worker: 7 }",
            "w => pl_x::w { setup: (), run: |u: ()| pl_x::w(), teardown: \"x\" }",
            "w => pl_x::w { setup: (), run: |u: ()| pl_x::w(), worker: \"*::a\", worker: \"*::b\" }",
        ] {
            assert!(cases(&wrap(case)).is_err(), "{case}");
        }
    }

    #[test]
    fn refuses_a_worker_glob_of_another_shape() {
        for glob in [
            "*::pl_x::job*",
            "*::job*",
            "pl_x::job",
            "*pl_x::job",
            "*::",
            "*::pl_x::",
            "*::pl_x::*::job",
            "*::pl x::job",
            "*::pl_x::job ",
            "*::pl_x::job::{{closure}}",
            "*::9job",
        ] {
            let case =
                format!("w => pl_x::w {{ setup: (), run: |u: ()| pl_x::w(), worker: {glob:?} }}");
            let err = cases(&wrap(&case)).unwrap_err();
            assert!(err.contains("worker glob"), "{glob}: {err}");
        }
    }

    #[test]
    fn refuses_a_worker_setup_that_calls_a_worker_function() {
        // The realistic mistake: a setup copied from a case without `worker:` that fills the
        // store by calling the function another worker case measures.
        let copied = "a => pl_x::S::apply_generation { setup: pl_x::change(), run: |c: pl_x::C| pl_x::S::apply_generation(&pl_x::S, c), worker: \"*::pl_x::job\" }\n\
             s => pl_x::S::set_doc_state { setup: { let store = pl_x::S::open(); store.apply_generation(pl_x::change()).unwrap(); store }, run: |s: &pl_x::S| pl_x::S::set_doc_state(s), worker: \"*::pl_x::job\" }";
        let err = cases(&wrap(copied)).unwrap_err();
        assert!(
            err.contains("case s: its setup calls `apply_generation`"),
            "{err}"
        );
        for setup in [
            "pl_x::S::apply_generation(&pl_x::S, pl_x::change())",
            "{ let v = vec![pl_x::S.set_doc_state()]; v }",
            "{ let s = pl_x::S::open(); s.set_doc_state(); s }",
        ] {
            let case = format!(
                "a => pl_x::S::apply_generation {{ setup: pl_x::change(), run: |c: pl_x::C| pl_x::S::apply_generation(&pl_x::S, c), worker: \"*::pl_x::job\" }}\n\
                 s => pl_x::S::set_doc_state {{ setup: {setup}, run: |s: &pl_x::S| pl_x::S::set_doc_state(s), worker: \"*::pl_x::job\" }}"
            );
            assert!(cases(&wrap(&case)).is_err(), "{setup}");
        }
    }

    #[test]
    fn a_setup_may_call_worker_functions_when_its_case_has_no_worker_or_only_names_them() {
        let found = cases(&wrap(
            "a => pl_x::S::apply_generation { setup: pl_x::change(), run: |c: pl_x::C| pl_x::S::apply_generation(&pl_x::S, c), worker: \"*::pl_x::job\" }\n\
             f => pl_x::S::files_of { setup: { let s = pl_x::S::open(); s.apply_generation(pl_x::change()).unwrap(); s }, run: |s: &pl_x::S| pl_x::S::files_of(s) }\n\
             o => pl_x::S::open { setup: { let named = pl_x::S::apply_generation; (named, \"apply_generation(\") }, run: |s: &(fn(), &str)| pl_x::S::open(s), worker: \"*::pl_x::job\" }",
        ))
        .unwrap();
        assert_eq!(found.len(), 3);
    }

    /// One Callgrind output file in which `pl_x::run` calls `callee` `calls` times.
    fn callgrind(dir: &std::path::Path, file: &str, callee: &str, calls: u64) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(file),
            format!("version: 1\ncreator: callgrind-3.25.1\nevents: Ir\n\nfn=pl_x::run\n0 5\ncfn={callee}\ncalls={calls} 0\n0 100\nfn={callee}\n0 100\n"),
        )
        .unwrap();
    }

    const WORKER_CASES: &str = "w => pl_x::S::apply { setup: (), run: |u: ()| pl_x::S::apply(), worker: \"*::pl_x::job\" }\n\
         n => pl_x::S::read { setup: (), run: |u: ()| pl_x::S::read() }";

    #[test]
    fn worker_calls_sums_the_calls_of_every_thread() {
        let dir = tempfile::tempdir().unwrap();
        let case = dir.path().join("w.case");
        callgrind(&case, "callgrind.w.case.t1.p1.out", "pl_x::other", 4);
        callgrind(&case, "callgrind.w.case.t2.p1.out", "crate_x::pl_x::job", 1);
        callgrind(
            &case,
            "callgrind.w.case.t2.p1.out.old",
            "crate_x::pl_x::job",
            7,
        );
        assert_eq!(
            worker_calls(&wrap(WORKER_CASES), None, dir.path(), None).unwrap(),
            vec![("w".to_owned(), "*::pl_x::job".to_owned(), 1)],
            "one call; an earlier run's .old file and a case without worker: are not read"
        );
        // A setup that ran the job on another thread, as a second store's writer would.
        callgrind(&case, "callgrind.w.case.t3.p1.out", "crate_x::pl_x::job", 1);
        assert_eq!(
            worker_calls(&wrap(WORKER_CASES), None, dir.path(), None).unwrap()[0].2,
            2
        );
    }

    #[test]
    fn worker_calls_reads_a_saved_baseline_when_asked() {
        // `--save-baseline=base` (bench-gate, for a crate whose gungraun bench is new) writes only
        // `*.out.base@base` files.
        let dir = tempfile::tempdir().unwrap();
        let case = dir.path().join("w.case");
        callgrind(
            &case,
            "callgrind.w.case.t2.p1.out.base@base",
            "crate_x::pl_x::job",
            1,
        );
        callgrind(
            &case,
            "callgrind.w.case.t3.p1.out.base@other",
            "crate_x::pl_x::job",
            5,
        );
        assert_eq!(
            worker_calls(&wrap(WORKER_CASES), None, dir.path(), Some("base")).unwrap()[0].2,
            1,
            "only that baseline's files"
        );
        let err = worker_calls(&wrap(WORKER_CASES), None, dir.path(), None).unwrap_err();
        assert!(
            err.contains("no Callgrind output"),
            "a plain run's files are *.out: {err}"
        );
        callgrind(&case, "callgrind.w.case.t2.p1.out", "crate_x::pl_x::job", 2);
        assert_eq!(
            worker_calls(&wrap(WORKER_CASES), None, dir.path(), None).unwrap()[0].2,
            2
        );
        assert_eq!(
            worker_calls(&wrap(WORKER_CASES), None, dir.path(), Some("base")).unwrap()[0].2,
            1
        );
    }

    #[test]
    fn worker_calls_matches_the_glob_exactly_and_reads_compressed_names() {
        let dir = tempfile::tempdir().unwrap();
        let case = dir.path().join("w.case");
        callgrind(
            &case,
            "callgrind.w.case.t2.p1.out",
            "crate_x::pl_x::job_x",
            1,
        );
        callgrind(
            &case,
            "callgrind.w.case.t3.p1.out",
            "pl_x::job::{{closure}}",
            1,
        );
        assert_eq!(
            worker_calls(&wrap(WORKER_CASES), None, dir.path(), None).unwrap()[0].2,
            0
        );
        callgrind(
            &case,
            "callgrind.w.case.t4.p1.out",
            "(12) crate::pl_x::job",
            3,
        );
        assert_eq!(
            worker_calls(&wrap(WORKER_CASES), None, dir.path(), None).unwrap()[0].2,
            3
        );
    }

    #[test]
    fn worker_calls_refuses_a_case_without_output_and_an_unreadable_count() {
        let dir = tempfile::tempdir().unwrap();
        let err = worker_calls(&wrap(WORKER_CASES), None, dir.path(), None).unwrap_err();
        assert!(err.starts_with("case w: "), "{err}");
        let case = dir.path().join("w.case");
        std::fs::create_dir_all(&case).unwrap();
        let err = worker_calls(&wrap(WORKER_CASES), None, dir.path(), None).unwrap_err();
        assert!(err.contains("no Callgrind output"), "{err}");
        std::fs::write(
            case.join("callgrind.w.case.t1.p1.out"),
            "cfn=crate_x::pl_x::job\ncalls=x 0\n",
        )
        .unwrap();
        let err = worker_calls(&wrap(WORKER_CASES), None, dir.path(), None).unwrap_err();
        assert!(err.contains("unreadable `calls=x 0`"), "{err}");
    }

    #[test]
    fn glob_matching_follows_callgrind() {
        assert!(glob_matches(
            "*::catalogue::writer::job_batch",
            "pl_store::catalogue::writer::job_batch"
        ));
        assert!(!glob_matches(
            "*::catalogue::writer::job_batch",
            "pl_store::catalogue::writer::job_batch_x"
        ));
        assert!(glob_matches("*::job*", "a::job::{{closure}}"));
        assert!(glob_matches("a?c", "abc"));
        assert!(!glob_matches("a?c", "ac"));
        assert!(glob_matches("*", ""));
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

    /// A `worker:` case benchmarking `pl_x::T::run` whose setup is `setup`.
    fn worker_case(setup: &str) -> String {
        wrap(&format!(
            "w => pl_x::T::run {{ setup: {setup}, run: |t: &mut pl_x::T| pl_x::T::run(t), worker: \"*::pl_x::job\" }}"
        ))
    }

    #[test]
    fn an_included_setup_is_read_and_checked_like_one_written_inline() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        file("calls.rs.in", "{ let t = pl_x::T::new(); t.run(); t }");
        file(
            "clean.rs.in",
            "{ let make: fn() -> pl_x::T = pl_x::T::new; make() }",
        );
        file("outer.rs.in", "(include!(\"clean.rs.in\"))");
        file("outer_calls.rs.in", "include!(\"calls.rs.in\")");
        // The included file calls the function the worker case benchmarks: refused, as inline.
        let err = cases_in(
            &worker_case("(include!(\"calls.rs.in\"))(0)"),
            Some(dir.path()),
        )
        .unwrap_err();
        assert!(err.contains("its setup calls `run`"), "{err}");
        let err = cases_in(
            &worker_case("include!(\"outer_calls.rs.in\")"),
            Some(dir.path()),
        )
        .unwrap_err();
        assert!(err.contains("its setup calls `run`"), "nested: {err}");
        // Positive controls: an included file without that call, directly and nested.
        for setup in ["include!(\"clean.rs.in\")", "include!(\"outer.rs.in\")"] {
            let found = cases_in(&worker_case(setup), Some(dir.path())).unwrap();
            assert_eq!(found[0].id, "w", "{setup}");
        }
    }

    #[test]
    fn a_setup_include_must_be_a_readable_expression_file_next_to_cases_rs() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        file("item.rs.in", "fn helper() {}");
        file("self.rs.in", "include!(\"self.rs.in\")");
        let refused = |setup: &str, why: &str| {
            let err = cases_in(&worker_case(setup), Some(dir.path())).unwrap_err();
            assert!(err.contains(why), "{setup}: {err}");
        };
        refused("include!(\"item.rs.in\")", "must be one expression");
        refused("include!(\"missing.rs.in\")", "missing.rs.in");
        refused("include!(\"../escape.rs.in\")", "no path separator");
        refused("include!(concat!(\"a\", \"b\"))", "one string literal");
        refused("include!(\"self.rs.in\")", "nest more than");
        // Without a directory (`cases`), an include cannot be checked: refused.
        let err = cases(&worker_case("include!(\"item.rs.in\")")).unwrap_err();
        assert!(err.contains("with its directory"), "{err}");
    }

    #[test]
    fn a_group_setup_comes_first_and_is_not_a_case() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("build.rs.in"), "|big: bool| big").unwrap();
        // It runs natively, once, before any case's Valgrind process, so it may call what a
        // worker case benchmarks (here `run`), and its include is read like a setup's.
        let source = wrap(
            "group_setup: { (include!(\"build.rs.in\"))(true); let mut t = pl_x::T::new(); t.run(); };\n\
             w => pl_x::T::run { setup: pl_x::T::new(), run: |t: &mut pl_x::T| pl_x::T::run(t), worker: \"*::pl_x::job\" }\n\
             group_setup => pl_x::group_setup { setup: (), run: |u: ()| pl_x::group_setup() }",
        );
        let ids: Vec<String> = cases_in(&source, Some(dir.path()))
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(
            ids,
            ["w", "group_setup"],
            "a case may still be named group_setup"
        );
        assert_eq!(
            gungraun_ids(&source, Some(dir.path())).unwrap(),
            [
                "gungraun::benches::w case",
                "gungraun::benches::group_setup case"
            ]
        );
    }

    #[test]
    fn a_group_setup_anywhere_but_first_or_without_cases_is_refused() {
        let case = "a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }";
        let refused = |body: &str, why: &str| {
            let err = cases(&wrap(body)).unwrap_err();
            assert!(err.contains(why), "{body}: {err}");
        };
        let first = "the group setup and teardown come first, before every case: `group_setup:` then `group_teardown:`, each at most once";
        refused(&format!("{case}\ngroup_setup: ();"), first);
        refused(
            &format!("group_setup: ();\ngroup_setup: ();\n{case}"),
            first,
        );
        refused(&format!("{case}\ngroup_teardown: ();"), first);
        refused(
            &format!("group_teardown: ();\ngroup_setup: ();\n{case}"),
            first,
        );
        refused(
            &format!("group_setup: ();\ngroup_teardown: ();\ngroup_teardown: ();\n{case}"),
            first,
        );
        let needs_a_case = "a group setup or teardown needs at least one case after it";
        refused("group_setup: ();", needs_a_case);
        refused("group_teardown: ();", needs_a_case);
        refused("group_setup: ();\ngroup_teardown: ();", needs_a_case);
        let expected = "expected `group_setup: <expr>;`, `group_teardown: <expr>;` or a case `<id> => <path> { .. }`, found `setup:`";
        refused(&format!("setup: ();\n{case}"), expected);
        refused(&format!("group_setup: ()\n{case}"), "expected `;`");
        refused(&format!("group_teardown: ()\n{case}"), "expected `;`");
    }

    #[test]
    fn a_group_teardown_follows_the_setup_or_stands_alone_and_is_not_a_case() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("root.rs.in"), "|mode: &str| mode.len()").unwrap();
        let case = "a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }";
        for head in [
            "group_setup: { (include!(\"root.rs.in\"))(\"setup\"); };\ngroup_teardown: { (include!(\"root.rs.in\"))(\"teardown\"); };",
            "group_teardown: { (include!(\"root.rs.in\"))(\"teardown\"); };",
        ] {
            let source = wrap(&format!("{head}\n{case}"));
            let ids: Vec<String> = cases_in(&source, Some(dir.path()))
                .unwrap()
                .into_iter()
                .map(|c| c.id)
                .collect();
            assert_eq!(ids, ["a"], "{head}");
            assert_eq!(
                gungraun_ids(&source, Some(dir.path())).unwrap(),
                ["gungraun::benches::a case"]
            );
        }
        let err = cases_in(
            &wrap(&format!(
                "group_teardown: include!(\"missing.rs.in\");\n{case}"
            )),
            Some(dir.path()),
        )
        .unwrap_err();
        assert!(err.starts_with("group teardown: "), "{err}");
        assert!(err.contains("missing.rs.in"), "{err}");
    }

    #[test]
    fn a_group_setup_include_is_checked_like_a_setup_include() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("item.rs.in"), "fn helper() {}").unwrap();
        let case = "a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }";
        for (setup, why) in [
            ("include!(\"item.rs.in\")", "must be one expression"),
            ("include!(\"missing.rs.in\")", "missing.rs.in"),
        ] {
            let err = cases_in(
                &wrap(&format!("group_setup: {setup};\n{case}")),
                Some(dir.path()),
            )
            .unwrap_err();
            assert!(err.starts_with("group setup: "), "{setup}: {err}");
            assert!(err.contains(why), "{setup}: {err}");
        }
        let err = cases(&wrap(&format!(
            "group_setup: include!(\"item.rs.in\");\n{case}"
        )))
        .unwrap_err();
        assert!(err.contains("with its directory"), "{err}");
    }

    #[test]
    fn a_run_body_may_not_include_code() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("run.rs.in"), "pl_x::a()").unwrap();
        let err = cases_in(
            &wrap("a => pl_x::a { setup: (), run: |u: ()| include!(\"run.rs.in\") }"),
            Some(dir.path()),
        )
        .unwrap_err();
        assert!(err.contains("may not use `include!`"), "{err}");
    }
}
