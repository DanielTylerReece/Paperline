// SPDX-License-Identifier: AGPL-3.0-or-later
//! Macros: which invocations hide functions from the scanner.
//!
//! - A crate-local `macro_rules!` whose transcriber contains `fn` or `impl` tokens, or invokes a
//!   crate-local macro that does, can emit functions the scanner never sees: every invocation of
//!   it, wherever it is written, is opaque. A pass-through transcriber (`$($t:tt)*` re-emitted
//!   unchanged) contains neither, so its invocations stay transparent and their tokens are read.
//! - An attribute other than the builtin and tool attributes is an attribute macro: the item it
//!   annotates is opaque. Derives are not attribute macros (they implement traits, and impls of
//!   external traits are not counted); single-segment attributes on a struct, enum or union that
//!   also derives are taken to be derive helpers (`#[serde(..)]`).
//!
//! Invocations are numbered per file and macro path in reading order, so an exemption names one
//! invocation (`invocation = 2`), not every use of a macro in a file.

use super::*;

/// A crate-local `macro_rules!` definition, as far as the gate cares.
pub(super) struct MacroRules {
    /// A transcriber contains `fn` or `impl` tokens (or the definition could not be read).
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
    attr: bool,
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

    /// Records an invocation and returns its index.
    pub(super) fn invocation(
        &mut self,
        path: &syn::Path,
        ctx: &Ctx,
        scope: ScopeId,
        attr: bool,
    ) -> usize {
        let mac = compact(&path.to_token_stream());
        let count = self
            .invocation_counts
            .entry((ctx.file.clone(), mac.clone()))
            .or_insert(0);
        *count += 1;
        let ordinal = *count;
        self.invocations.push(Invocation {
            file: ctx.file.clone(),
            name: macro_name(path),
            mac,
            ordinal,
            attr,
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
            if !invocation.attr && !invocation.opaque && emitting.contains(&invocation.name) {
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
                attr: i.attr,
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
            TokenTree::Ident(id) if id == "fn" || id == "impl" => rules.emits = true,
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

/// True when single-segment unknown attributes on `item` may be derive helpers.
pub(super) fn derive_helpers_allowed(item: &Item) -> bool {
    matches!(item, Item::Struct(_) | Item::Enum(_) | Item::Union(_))
        && item_attrs(item).iter().any(|a| a.path().is_ident("derive"))
}

/// The attribute macros among `attrs`, including those a `cfg_attr` may apply.
pub(super) fn attribute_macros(attrs: &[Attribute], derive_helpers: bool) -> Vec<syn::Path> {
    let mut found = Vec::new();
    for attr in attrs {
        macros_in(&attr.meta, derive_helpers, &mut found);
    }
    found
}

fn macros_in(meta: &syn::Meta, derive_helpers: bool, found: &mut Vec<syn::Path>) {
    let path = meta.path();
    if path.is_ident("cfg_attr") {
        let applied = match meta {
            syn::Meta::List(list) => list
                .parse_args_with(Punctuated::<syn::Meta, Token![,]>::parse_terminated)
                .ok(),
            _ => None,
        };
        match applied {
            // The first entry is the predicate; the rest are the attributes it applies.
            Some(metas) => {
                for inner in metas.iter().skip(1) {
                    macros_in(inner, derive_helpers, found);
                }
            }
            None => found.push(path.clone()),
        }
        return;
    }
    let builtin = match path.get_ident() {
        Some(ident) => BUILTIN.contains(&ident.to_string().as_str()) || derive_helpers,
        None => path
            .segments
            .first()
            .is_some_and(|s| TOOLS.contains(&s.ident.to_string().as_str())),
    };
    if !builtin {
        found.push(path.clone());
    }
}
