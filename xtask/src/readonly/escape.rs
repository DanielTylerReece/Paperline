// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `http-escape` rule: a reqwest value never leaves the http family, `crates/pl-sync/src/http.rs`
//! and every file under `crates/pl-sync/src/http/`. The token rules already keep write verbs and
//! generic requests out of those files; this rule keeps the client itself in, so no other file can
//! send a PUT through it.
//!
//! The family is parsed with syn. A name "names reqwest" when it is `reqwest` itself or *tainted*:
//! brought in by a `use` or `extern crate` from reqwest, a type alias of a tainted type, or a local
//! `macro_rules!` whose body names reqwest (followed to a fixed point across the whole family, so a
//! child module's `super::Client` counts). Reported, at any nesting depth (function bodies
//! included):
//! - a `use`, `extern crate`, function signature, field, enum, type alias, const, static or trait
//!   with any visibility but private that names reqwest;
//! - a trait impl that names reqwest, unless it is `From<reqwest::Error>` (or an alias of it): an
//!   impl applies crate-wide wherever it is written;
//! - a glob import from reqwest, even a private one, because the names it brings in are untracked;
//! - a `#[macro_export]` macro, a call of a local macro, or an item-position macro call that names
//!   reqwest, and a derive or attribute macro on an item that names reqwest (other than the std
//!   trait-only derives), because their expansions cannot be checked here.
//!
//! Residuals a syntax check cannot close: a value moved out as `Box<dyn Any>` or through a closure
//! returning only std types (it can then send only what the closure sends; write verbs and generic
//! requests are still banned in the family by the token rules), and a macro from another crate
//! that, called at statement position, generates an impl from tokens that name no reqwest item.

use super::Finding;
use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::BTreeSet;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};

const RULE: &str = "http-escape";

/// Derives that only implement a std trait over the fields as they are: they expose nothing.
const TRAIT_ONLY_DERIVES: [&str; 9] = [
    "Debug",
    "Clone",
    "Copy",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "Hash",
    "Default",
];

/// Built-in and tool attributes, and the attribute macros known not to change an item's surface.
const INERT_ATTRIBUTES: [&str; 22] = [
    "doc",
    "cfg",
    "cfg_attr",
    "allow",
    "warn",
    "deny",
    "expect",
    "forbid",
    "derive",
    "inline",
    "must_use",
    "repr",
    "non_exhaustive",
    "deprecated",
    "cold",
    "track_caller",
    "test",
    "ignore",
    "should_panic",
    "rustfmt",
    "clippy",
    "diagnostic",
];
const INERT_ATTRIBUTE_MACROS: [&str; 3] = ["tokio::test", "tokio::main", "tracing::instrument"];

/// Runs the rule over every parsed file of the family (path relative to the root, syntax tree).
pub(super) fn check(files: &[(String, syn::File)]) -> Vec<Finding> {
    let taint = Taint::collect(files);
    let mut findings = Vec::new();
    for (file, ast) in files {
        let mut checker = Checker {
            taint: &taint,
            file,
            findings: &mut findings,
        };
        checker.visit_file(ast);
    }
    findings
}

/// Names that refer to reqwest items.
struct Taint {
    names: BTreeSet<String>,
    /// Names bound to `reqwest::Error` itself (allowed in `impl From<_>`).
    error_aliases: BTreeSet<String>,
    /// Local `macro_rules!` whose body names reqwest.
    macros: BTreeSet<String>,
}

impl Taint {
    fn collect(files: &[(String, syn::File)]) -> Taint {
        let mut taint = Taint {
            names: BTreeSet::from(["reqwest".to_owned()]),
            error_aliases: BTreeSet::new(),
            macros: BTreeSet::new(),
        };
        loop {
            let before = (taint.names.len(), taint.error_aliases.len());
            for (_, ast) in files {
                Collector { taint: &mut taint }.visit_file(ast);
            }
            if (taint.names.len(), taint.error_aliases.len()) == before {
                return taint;
            }
        }
    }

    fn mentions(&self, tokens: TokenStream) -> bool {
        tokens.into_iter().any(|tree| match tree {
            TokenTree::Ident(ident) => self.names.contains(&ident.to_string()),
            TokenTree::Group(group) => self.mentions(group.stream()),
            TokenTree::Punct(_) | TokenTree::Literal(_) => false,
        })
    }

    fn mentions_node(&self, node: &impl ToTokens) -> bool {
        self.mentions(node.to_token_stream())
    }
}

/// One step of the taint fixed point.
struct Collector<'a> {
    taint: &'a mut Taint,
}

impl Collector<'_> {
    fn use_tree(&mut self, tree: &syn::UseTree, path: &mut Vec<String>, tainted: bool) {
        match tree {
            syn::UseTree::Path(p) => {
                let segment = p.ident.to_string();
                let tainted = tainted || self.taint.names.contains(&segment);
                path.push(segment);
                self.use_tree(&p.tree, path, tainted);
                path.pop();
            }
            syn::UseTree::Name(n) => {
                let name = n.ident.to_string();
                if tainted || self.taint.names.contains(&name) {
                    let bound = if name == "self" {
                        path.last().cloned().unwrap_or(name.clone())
                    } else {
                        name.clone()
                    };
                    if is_reqwest_error(path, &name) {
                        self.taint.error_aliases.insert(bound.clone());
                    }
                    self.taint.names.insert(bound);
                }
            }
            syn::UseTree::Rename(r) => {
                let name = r.ident.to_string();
                if tainted || self.taint.names.contains(&name) {
                    let bound = r.rename.to_string();
                    if is_reqwest_error(path, &name) {
                        self.taint.error_aliases.insert(bound.clone());
                    }
                    self.taint.names.insert(bound);
                }
            }
            syn::UseTree::Glob(_) => {}
            syn::UseTree::Group(g) => {
                for item in &g.items {
                    self.use_tree(item, path, tainted);
                }
            }
        }
    }
}

/// `path::name` is `reqwest::Error`.
fn is_reqwest_error(path: &[String], name: &str) -> bool {
    path.len() == 1 && path.first().is_some_and(|p| p == "reqwest") && name == "Error"
}

impl<'ast> Visit<'ast> for Collector<'_> {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.use_tree(&item.tree, &mut Vec::new(), false);
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        if self.taint.names.contains(&item.ident.to_string()) {
            let bound = item.rename.as_ref().map_or(&item.ident, |(_, r)| r);
            self.taint.names.insert(bound.to_string());
        }
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        if self.taint.mentions_node(&item.ty) {
            self.taint.names.insert(item.ident.to_string());
        }
        visit::visit_item_type(self, item);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.mac.path.is_ident("macro_rules")
            && let Some(ident) = &item.ident
            && self.taint.mentions(item.mac.tokens.clone())
        {
            self.taint.names.insert(ident.to_string());
            self.taint.macros.insert(ident.to_string());
        }
    }
}

/// The reporting pass over one file.
struct Checker<'a> {
    taint: &'a Taint,
    file: &'a str,
    findings: &'a mut Vec<Finding>,
}

fn is_exposed(vis: &syn::Visibility) -> bool {
    !matches!(vis, syn::Visibility::Inherited)
}

fn vis_text(vis: &syn::Visibility) -> String {
    vis.to_token_stream().to_string().replace(' ', "")
}

fn path_text(path: &syn::Path) -> String {
    path.to_token_stream().to_string().replace(' ', "")
}

impl Checker<'_> {
    fn report(&mut self, detail: String) {
        self.findings.push(Finding {
            file: self.file.to_owned(),
            rule: RULE,
            detail,
        });
    }

    /// Derives and attribute macros on an item that names reqwest.
    fn check_attributes(&mut self, attrs: &[syn::Attribute], what: &str, item: &impl ToTokens) {
        if !self.taint.mentions_node(item) {
            return;
        }
        for attr in attrs {
            let path = attr.path();
            if path.is_ident("derive") {
                let derives = attr
                    .parse_args_with(Punctuated::<syn::Path, syn::Token![,]>::parse_terminated)
                    .map(|list| list.into_iter().collect::<Vec<_>>());
                match derives {
                    Ok(derives) => {
                        for derive in derives {
                            let last = derive.segments.last().map(|s| s.ident.to_string());
                            if !last.is_some_and(|l| TRAIT_ONLY_DERIVES.contains(&l.as_str())) {
                                self.report(format!(
                                    "derive `{}` on {what}, which names reqwest: its expansion cannot be checked",
                                    path_text(&derive)
                                ));
                            }
                        }
                    }
                    Err(_) => self.report(format!(
                        "unreadable derive list on {what}, which names reqwest"
                    )),
                }
            } else {
                let first = path.segments.first().map(|s| s.ident.to_string());
                let inert = first.is_some_and(|f| INERT_ATTRIBUTES.contains(&f.as_str()))
                    || INERT_ATTRIBUTE_MACROS.contains(&path_text(path).as_str());
                if !inert {
                    self.report(format!(
                        "attribute `#[{}]` on {what}, which names reqwest: it can rewrite the item",
                        path_text(path)
                    ));
                }
            }
        }
    }

    fn check_fields(&mut self, fields: &syn::Fields, owner: &str, owner_exposed: Option<bool>) {
        for (i, field) in fields.iter().enumerate() {
            // Enum variant fields are as visible as the enum; struct and union fields have their own.
            let exposed = owner_exposed.unwrap_or_else(|| is_exposed(&field.vis));
            if exposed && self.taint.mentions_node(&field.ty) {
                let name = field
                    .ident
                    .as_ref()
                    .map_or_else(|| i.to_string(), ToString::to_string);
                self.report(format!(
                    "field `{name}` of `{owner}` is visible outside its module and holds reqwest"
                ));
            }
        }
    }

    /// `From<reqwest::Error>`, the one trait impl that may name reqwest.
    fn is_from_reqwest_error(&self, trait_path: &syn::Path) -> bool {
        let segments: Vec<&syn::PathSegment> = trait_path.segments.iter().collect();
        let Some((last, prefix)) = segments.split_last() else {
            return false;
        };
        if last.ident != "From"
            || !prefix
                .iter()
                .all(|s| matches!(s.ident.to_string().as_str(), "std" | "core" | "convert"))
        {
            return false;
        }
        let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
            return false;
        };
        let generic: Vec<&syn::GenericArgument> = args.args.iter().collect();
        let [syn::GenericArgument::Type(syn::Type::Path(arg))] = generic[..] else {
            return false;
        };
        if arg.qself.is_some() {
            return false;
        }
        let segments: Vec<String> = arg
            .path
            .segments
            .iter()
            .filter(|s| s.arguments.is_none())
            .map(|s| s.ident.to_string())
            .collect();
        if segments.len() != arg.path.segments.len() {
            return false;
        }
        match segments.as_slice() {
            [krate, error] => krate == "reqwest" && error == "Error",
            [alias] => self.taint.error_aliases.contains(alias),
            _ => false,
        }
    }
}

impl<'ast> Visit<'ast> for Checker<'_> {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if has_tainted_glob(self.taint, &item.tree, false) {
            self.report(
                "glob import from reqwest: the names it brings in cannot be tracked".to_owned(),
            );
        } else if is_exposed(&item.vis) && self.taint.mentions_node(&item.tree) {
            self.report(format!(
                "`{} use` re-exports a reqwest name",
                vis_text(&item.vis)
            ));
        }
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        if is_exposed(&item.vis) && self.taint.names.contains(&item.ident.to_string()) {
            self.report(format!(
                "`{} extern crate {}`",
                vis_text(&item.vis),
                item.ident
            ));
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let what = format!("fn `{}`", item.sig.ident);
        if is_exposed(&item.vis) && self.taint.mentions_node(&item.sig) {
            self.report(format!(
                "{what} is `{}` and its signature names reqwest",
                vis_text(&item.vis)
            ));
        }
        self.check_attributes(&item.attrs, &what, item);
        visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let what = format!("method `{}`", item.sig.ident);
        if is_exposed(&item.vis) && self.taint.mentions_node(&item.sig) {
            self.report(format!(
                "{what} is `{}` and its signature names reqwest",
                vis_text(&item.vis)
            ));
        }
        self.check_attributes(&item.attrs, &what, item);
        visit::visit_impl_item_fn(self, item);
    }

    fn visit_impl_item_const(&mut self, item: &'ast syn::ImplItemConst) {
        if is_exposed(&item.vis) && self.taint.mentions_node(&item.ty) {
            self.report(format!("associated const `{}` names reqwest", item.ident));
        }
        visit::visit_impl_item_const(self, item);
    }

    fn visit_impl_item_type(&mut self, item: &'ast syn::ImplItemType) {
        if is_exposed(&item.vis) && self.taint.mentions_node(&item.ty) {
            self.report(format!("associated type `{}` names reqwest", item.ident));
        }
        visit::visit_impl_item_type(self, item);
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        let owner = item.ident.to_string();
        self.check_fields(&item.fields, &owner, None);
        self.check_attributes(&item.attrs, &format!("struct `{owner}`"), item);
        visit::visit_item_struct(self, item);
    }

    fn visit_item_union(&mut self, item: &'ast syn::ItemUnion) {
        let owner = item.ident.to_string();
        let fields = syn::Fields::Named(item.fields.clone());
        self.check_fields(&fields, &owner, None);
        self.check_attributes(&item.attrs, &format!("union `{owner}`"), item);
        visit::visit_item_union(self, item);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        let owner = item.ident.to_string();
        let exposed = is_exposed(&item.vis);
        for variant in &item.variants {
            self.check_fields(
                &variant.fields,
                &format!("{owner}::{}", variant.ident),
                Some(exposed),
            );
        }
        self.check_attributes(&item.attrs, &format!("enum `{owner}`"), item);
        visit::visit_item_enum(self, item);
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        if is_exposed(&item.vis) && self.taint.mentions_node(&item.ty) {
            self.report(format!(
                "type `{}` is `{}` and names reqwest",
                item.ident,
                vis_text(&item.vis)
            ));
        }
        visit::visit_item_type(self, item);
    }

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        if is_exposed(&item.vis) && self.taint.mentions_node(&item.ty) {
            self.report(format!(
                "const `{}` is `{}` and its type names reqwest",
                item.ident,
                vis_text(&item.vis)
            ));
        }
        visit::visit_item_const(self, item);
    }

    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        if is_exposed(&item.vis) && self.taint.mentions_node(&item.ty) {
            self.report(format!(
                "static `{}` is `{}` and its type names reqwest",
                item.ident,
                vis_text(&item.vis)
            ));
        }
        visit::visit_item_static(self, item);
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        if is_exposed(&item.vis) && self.taint.mentions_node(item) {
            self.report(format!(
                "trait `{}` is `{}` and names reqwest",
                item.ident,
                vis_text(&item.vis)
            ));
        }
        visit::visit_item_trait(self, item);
    }

    fn visit_item_trait_alias(&mut self, item: &'ast syn::ItemTraitAlias) {
        if is_exposed(&item.vis) && self.taint.mentions_node(item) {
            self.report(format!("trait alias `{}` names reqwest", item.ident));
        }
        visit::visit_item_trait_alias(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if let Some((trait_path, _)) = &item.trait_
            && self.taint.mentions_node(item)
            && !self.is_from_reqwest_error(trait_path)
        {
            self.report(format!(
                "`impl {} for {}` names reqwest; of trait impls only From<reqwest::Error> may",
                path_text(trait_path),
                item.self_ty.to_token_stream().to_string().replace(' ', "")
            ));
        }
        self.check_attributes(&item.attrs, "an impl", item);
        visit::visit_item_impl(self, item);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.mac.path.is_ident("macro_rules") {
            let exported = item.attrs.iter().any(|a| a.path().is_ident("macro_export"));
            if exported && self.taint.mentions(item.mac.tokens.clone()) {
                let name = item
                    .ident
                    .as_ref()
                    .map_or_else(String::new, ToString::to_string);
                self.report(format!("`#[macro_export]` macro `{name}` names reqwest"));
            }
        } else if self.taint.mentions_node(&item.mac) {
            self.report(format!(
                "macro call `{}!` at item position names reqwest: its expansion cannot be checked",
                path_text(&item.mac.path)
            ));
        }
        // Not visit::visit_item_macro: visit_macro below would report the same call again.
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let last = mac.path.segments.last().map(|s| s.ident.to_string());
        if last.is_some_and(|l| self.taint.macros.contains(&l)) {
            self.report(format!(
                "call of macro `{}!`, whose body names reqwest: its expansion cannot be checked",
                path_text(&mac.path)
            ));
        }
        visit::visit_macro(self, mac);
    }
}

/// A glob in `tree` under a path that names reqwest.
fn has_tainted_glob(taint: &Taint, tree: &syn::UseTree, tainted: bool) -> bool {
    match tree {
        syn::UseTree::Path(p) => {
            let tainted = tainted || taint.names.contains(&p.ident.to_string());
            has_tainted_glob(taint, &p.tree, tainted)
        }
        syn::UseTree::Glob(_) => tainted,
        syn::UseTree::Group(g) => g.items.iter().any(|t| has_tainted_glob(taint, t, tainted)),
        syn::UseTree::Name(_) | syn::UseTree::Rename(_) => false,
    }
}
