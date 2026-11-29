// SPDX-License-Identifier: AGPL-3.0-or-later
//! Macros and attributes: which invocations hide functions from the scanner.
//!
//! - A crate-local `macro_rules!` whose transcriber contains `fn`, `impl` or `mod` tokens, or
//!   invokes a crate-local macro that does, can emit items the scanner never sees: every
//!   invocation of it, wherever it is written, is opaque. A pass-through transcriber
//!   (`$($t:tt)*` re-emitted unchanged) contains none, so its invocations stay transparent and
//!   their tokens are read.
//! - An attribute other than the builtin and tool attributes is an attribute macro: the item it
//!   annotates is opaque.
//! - Only derives known to implement traits and nothing else are ignored: the std derives
//!   (`Debug`, `Clone`, `Copy`, `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Hash`, `Default`),
//!   `serde::{Serialize, Deserialize}` and `thiserror::Error`, by bare or full path. Every other
//!   derive may generate inherent functions (`derive-new`, `derive_more`, `getset`) and is opaque.
//!   A helper attribute is accepted only when its derive is on the same item (directly or inside
//!   `cfg_attr`): `serde` for serde, `error`/`from`/`source`/`backtrace` for thiserror, `default`
//!   for `Default`. Any other single-segment attribute is an attribute macro.
//! - An `allow`, `expect` or `warn` attribute naming `unnameable_types` (outer, inner, or applied
//!   by `cfg_attr`) is opaque: it would let a public function return a type whose methods no path
//!   can name.
//!
//! Each finding is numbered per file and key (`include`, `derive(new)`, `allow(unnameable_types)`)
//! in reading order, so an exemption names one invocation (`invocation = 2`).

use super::*;

/// A crate-local `macro_rules!` definition, as far as the gate cares.
pub(super) struct MacroRules {
    /// A transcriber contains `fn`, `impl` or `mod` tokens (or the definition could not be read).
    emits: bool,
    /// Macros its transcribers invoke (last path segment).
    invokes: Vec<String>,
}

/// One macro invocation the scanner met.
pub(super) struct Invocation {
    file: PathBuf,
    mac: String,
    name: String,
    ordinal: usize,
    kind: OpaqueKind,
    module: ScopeId,
    opaque: bool,
}

/// Builtin attributes (not macros).
const BUILTIN: &[&str] = &[
    "allow",
    "automatically_derived",
    "bench",
    "cfg",
    "cfg_attr",
    "cold",
    "collapse_debuginfo",
    "coverage",
    "crate_name",
    "crate_type",
    "debugger_visualizer",
    "deny",
    "deprecated",
    "derive",
    "doc",
    "expect",
    "export_name",
    "feature",
    "forbid",
    "global_allocator",
    "ignore",
    "inline",
    "instruction_set",
    "link",
    "link_name",
    "link_ordinal",
    "link_section",
    "macro_export",
    "macro_use",
    "must_use",
    "naked",
    "no_builtins",
    "no_implicit_prelude",
    "no_link",
    "no_main",
    "no_mangle",
    "no_std",
    "non_exhaustive",
    "panic_handler",
    "path",
    "proc_macro",
    "proc_macro_attribute",
    "proc_macro_derive",
    "recursion_limit",
    "repr",
    "should_panic",
    "target_feature",
    "test",
    "track_caller",
    "type_length_limit",
    "unsafe",
    "used",
    "warn",
    "windows_subsystem",
];

/// Tool attribute namespaces (`#[rustfmt::skip]`, `#[clippy::..]`, `#[diagnostic::..]`).
const TOOLS: &[&str] = &[
    "clippy",
    "diagnostic",
    "miri",
    "rust_analyzer",
    "rustdoc",
    "rustfmt",
];

impl CrateApi {
    /// Records a `macro_rules!` definition.
    pub(super) fn define_macro(&mut self, name: &str, body: &TokenStream) {
        self.macros
            .entry(name.to_owned())
            .or_default()
            .push(classify(body));
    }

    /// Records a function-like macro invocation and returns its index.
    pub(super) fn invocation(&mut self, path: &syn::Path, ctx: &Ctx, scope: ScopeId) -> usize {
        let mac = compact(&path.to_token_stream());
        self.record(mac, macro_name(path), OpaqueKind::Macro, ctx, scope)
    }

    /// Records an invocation of `mac` (the exemption key) and returns its index.
    pub(super) fn record(
        &mut self,
        mac: String,
        name: String,
        kind: OpaqueKind,
        ctx: &Ctx,
        scope: ScopeId,
    ) -> usize {
        let count = self
            .invocation_counts
            .entry((ctx.file.clone(), mac.clone()))
            .or_insert(0);
        *count += 1;
        let ordinal = *count;
        self.invocations.push(Invocation {
            file: ctx.file.clone(),
            name,
            mac,
            ordinal,
            kind,
            module: self.module_of(scope),
            opaque: false,
        });
        self.invocations.len() - 1
    }

    /// True when a crate-local macro named `name` is already known to emit `fn` or `impl`.
    pub(super) fn emits(&self, name: &str) -> bool {
        self.macros
            .get(name)
            .is_some_and(|defs| defs.iter().any(|d| d.emits))
    }

    pub(super) fn make_opaque(&mut self, index: usize) {
        let invocation = &mut self.invocations[index];
        invocation.opaque = true;
        let module = invocation.module;
        self.scopes[module].opaque = true;
    }

    /// After the scan: also makes opaque every invocation of a crate macro that emits functions
    /// directly or through another crate macro (definitions may come after their first use),
    /// then lists the opaque invocations.
    pub(super) fn settle_macros(&mut self) {
        let mut emitting: HashSet<String> = self
            .macros
            .iter()
            .filter(|(_, defs)| defs.iter().any(|d| d.emits))
            .map(|(name, _)| name.clone())
            .collect();
        loop {
            let more: Vec<String> = self
                .macros
                .iter()
                .filter(|(name, defs)| {
                    !emitting.contains(*name)
                        && defs
                            .iter()
                            .any(|d| d.invokes.iter().any(|n| emitting.contains(n)))
                })
                .map(|(name, _)| name.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            emitting.extend(more);
        }
        for index in 0..self.invocations.len() {
            let invocation = &self.invocations[index];
            if invocation.kind == OpaqueKind::Macro
                && !invocation.opaque
                && emitting.contains(&invocation.name)
            {
                self.make_opaque(index);
            }
        }
        self.opaque = self
            .invocations
            .iter()
            .filter(|i| i.opaque)
            .map(|i| OpaqueMacro {
                file: i.file.clone(),
                mac: i.mac.clone(),
                ordinal: i.ordinal,
                kind: i.kind,
            })
            .collect();
    }
}

/// The last segment of a macro path (`$crate::a::mk` → `mk`).
pub(super) fn macro_name(path: &syn::Path) -> String {
    path.segments
        .last()
        .map(|s| s.ident.to_string())
        .unwrap_or_default()
}

/// What a `macro_rules!` body can emit: `rule (; rule)*`, each `(matcher) => {transcriber}`.
fn classify(body: &TokenStream) -> MacroRules {
    let trees: Vec<TokenTree> = body.clone().into_iter().collect();
    let mut rules = MacroRules {
        emits: false,
        invokes: Vec::new(),
    };
    let mut i = 0;
    while i < trees.len() {
        let arrow = matches!(&trees.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '=')
            && matches!(&trees.get(i + 2), Some(TokenTree::Punct(p)) if p.as_char() == '>');
        match (&trees[i], arrow, trees.get(i + 3)) {
            (TokenTree::Group(_), true, Some(TokenTree::Group(transcriber))) => {
                transcriber_tokens(transcriber.stream(), &mut rules);
                i += 4;
                if matches!(trees.get(i), Some(TokenTree::Punct(p)) if p.as_char() == ';') {
                    i += 1;
                }
            }
            _ => {
                // Not the shape of a `macro_rules!` body: assume the worst.
                rules.emits = true;
                return rules;
            }
        }
    }
    rules
}

fn transcriber_tokens(tokens: TokenStream, rules: &mut MacroRules) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    for (i, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Ident(id) if id == "fn" || id == "impl" || id == "mod" => rules.emits = true,
            TokenTree::Ident(id)
                if matches!(trees.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!' && p.spacing() == Spacing::Alone)
                    && !is_keyword(&id.to_string()) =>
            {
                rules.invokes.push(id.to_string());
            }
            TokenTree::Group(g) => transcriber_tokens(g.stream(), rules),
            _ => {}
        }
    }
}

/// Derives that implement traits and generate nothing else, by full path; the last segment
/// alone (the bare derive name) is accepted too.
const TRAIT_ONLY_DERIVES: &[&str] = &[
    "std::fmt::Debug",
    "core::fmt::Debug",
    "std::clone::Clone",
    "core::clone::Clone",
    "std::marker::Copy",
    "core::marker::Copy",
    "std::cmp::PartialEq",
    "core::cmp::PartialEq",
    "std::cmp::Eq",
    "core::cmp::Eq",
    "std::cmp::PartialOrd",
    "core::cmp::PartialOrd",
    "std::cmp::Ord",
    "core::cmp::Ord",
    "std::hash::Hash",
    "core::hash::Hash",
    "std::default::Default",
    "core::default::Default",
    "serde::Serialize",
    "serde::Deserialize",
    "thiserror::Error",
];

/// The helper attributes each trait-only derive accepts on its item, by bare derive name.
fn helpers_of(derive: &str) -> &'static [&'static str] {
    match derive {
        "Serialize" | "Deserialize" => &["serde"],
        "Error" => &["error", "from", "source", "backtrace"],
        "Default" => &["default"],
        _ => &[],
    }
}

/// The bare name of a trait-only derive, or `None` when `path` is not one.
fn trait_only(path: &syn::Path) -> Option<String> {
    let text: String = compact(&path.to_token_stream());
    let text = text.trim_start_matches("::");
    TRAIT_ONLY_DERIVES
        .iter()
        .find(|full| *full == &text || full.rsplit("::").next() == Some(text))
        .and_then(|full| full.rsplit("::").next())
        .map(str::to_owned)
}

/// One attribute the scanner cannot see through.
pub(super) struct Finding {
    pub(super) kind: OpaqueKind,
    /// The exemption key (`tracing::instrument`, `derive(new)`, `allow(unnameable_types)`).
    pub(super) key: String,
}

/// The attribute macros, non-trait-only derives and `unnameable_types` allowances among `attrs`,
/// including those a `cfg_attr` may apply, in order.
pub(super) fn attribute_findings(attrs: &[Attribute]) -> Vec<Finding> {
    let metas: Vec<&syn::Meta> = attrs.iter().map(|a| &a.meta).collect();
    let mut applied = Vec::new();
    let mut found = Vec::new();
    for meta in metas {
        flatten(meta, &mut applied, &mut found);
    }
    let mut helpers: Vec<&str> = Vec::new();
    for meta in &applied {
        if meta.path().is_ident("derive") {
            for derive in derive_paths(meta) {
                if let Some(name) = trait_only(&derive) {
                    helpers.extend(helpers_of(&name));
                }
            }
        }
    }
    for meta in &applied {
        let path = meta.path();
        if path.is_ident("derive") {
            for derive in derive_paths(meta) {
                if trait_only(&derive).is_none() {
                    found.push(Finding {
                        kind: OpaqueKind::Derive,
                        key: format!("derive({})", compact(&derive.to_token_stream())),
                    });
                }
            }
        } else if ["allow", "expect", "warn"].iter().any(|l| path.is_ident(l)) {
            if names_unnameable_types(meta) {
                found.push(Finding {
                    kind: OpaqueKind::Lint,
                    key: format!("{}(unnameable_types)", compact(&path.to_token_stream())),
                });
            }
        } else if !is_builtin(path)
            && !path
                .get_ident()
                .is_some_and(|i| helpers.contains(&i.to_string().as_str()))
        {
            found.push(Finding {
                kind: OpaqueKind::Attribute,
                key: compact(&path.to_token_stream()),
            });
        }
    }
    found
}

/// The attributes `meta` applies, with every `cfg_attr` unwrapped (its predicate dropped).
fn flatten(meta: &syn::Meta, applied: &mut Vec<syn::Meta>, found: &mut Vec<Finding>) {
    if !meta.path().is_ident("cfg_attr") {
        applied.push(meta.clone());
        return;
    }
    let inner = match meta {
        syn::Meta::List(list) => list
            .parse_args_with(Punctuated::<syn::Meta, Token![,]>::parse_terminated)
            .ok(),
        _ => None,
    };
    match inner {
        // The first entry is the predicate; the rest are the attributes it applies.
        Some(metas) => {
            for applied_meta in metas.iter().skip(1) {
                flatten(applied_meta, applied, found);
            }
        }
        None => found.push(Finding {
            kind: OpaqueKind::Attribute,
            key: "cfg_attr".to_owned(),
        }),
    }
}

fn derive_paths(meta: &syn::Meta) -> Vec<syn::Path> {
    match meta {
        syn::Meta::List(list) => list
            .parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)
            .map(|paths| paths.into_iter().collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// True for `allow(.., unnameable_types, ..)` (any lint level attribute). Entries such as
/// `reason = ".."` are not lints; a list that does not parse is taken to name the lint (fail
/// closed).
fn names_unnameable_types(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::List(list) => list
            .parse_args_with(Punctuated::<syn::Meta, Token![,]>::parse_terminated)
            .map_or(true, |entries| {
                entries.iter().any(
                    |entry| matches!(entry, syn::Meta::Path(path) if path.is_ident("unnameable_types")),
                )
            }),
        _ => false,
    }
}

fn is_builtin(path: &syn::Path) -> bool {
    match path.get_ident() {
        Some(ident) => BUILTIN.contains(&ident.to_string().as_str()),
        None => path
            .segments
            .first()
            .is_some_and(|s| TOOLS.contains(&s.ident.to_string().as_str())),
    }
}
