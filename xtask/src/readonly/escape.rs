// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `http-escape` rule: a reqwest value never leaves the http family, `crates/pl-sync/src/http.rs`
//! and every file under `crates/pl-sync/src/http/`. The token rules already keep write verbs and
//! generic requests out of those files; this rule keeps the client itself in, so no other file can
//! send a PUT through it.
//!
//! The family is parsed with syn. Each file has its own set of *tainted* names: `reqwest`, and the
//! names its `use` and `extern crate` items bind to a reqwest path, its type aliases of tainted
//! types and its `macro_rules!` whose body names reqwest (followed to a fixed point). A path
//! names reqwest when its first segment is tainted in the file (`Client`, `reqwest::Client`,
//! `rq::Client`); `url::Url` and `rustls::Error` never do, whatever the file imports. A path
//! starting with `crate`, `self` or `super` is resolved through the family's module tree to the
//! file it reaches (`super::Client` from `http/raw.rs` is looked up in `http.rs`), and `use
//! super::*` brings that file's tainted names in. Reported, at any nesting depth (function bodies
//! included):
//! - a `use`, `extern crate`, function signature, field, enum, type alias, const, static or trait
//!   with any visibility but private that names reqwest;
//! - a trait impl whose header, associated types and consts or method signatures name reqwest,
//!   unless it is `From<reqwest::Error>` (or an alias of it). Method bodies may use reqwest: an
//!   impl applies crate-wide, but only its surface can hand a value out;
//! - a glob import from reqwest, even a private one, because the names it brings in are untracked;
//! - a `#[macro_export]` macro, a call of a local macro, or an item-position macro call that names
//!   reqwest, and a derive or attribute macro on an item that names reqwest (other than the std
//!   trait-only derives), because their expansions cannot be checked here;
//! - a `mod` with a `#[path]` attribute (or `cfg_attr(.., path = ..)`): it would pull a file from
//!   outside the family into it, with access to the family's private items. `include!` anywhere in
//!   `crates/pl-sync/src` is refused by the token pass in `readonly.rs`, for the same reason and
//!   for the converse (another module including `http.rs` gets its own copy of the private
//!   client).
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
const SRC: &str = "crates/pl-sync/src/";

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
    for (index, (file, ast)) in files.iter().enumerate() {
        let mut checker = Checker {
            scope: Scope {
                taint: &taint,
                index,
            },
            file,
            findings: &mut findings,
        };
        checker.visit_file(ast);
    }
    findings
}

/// The module path of a family file: `http.rs` is `[http]`, `http/a/mod.rs` is `[http, a]`.
fn module_path(file: &str) -> Vec<String> {
    let rel = file.strip_prefix(SRC).unwrap_or(file);
    let rel = rel.strip_suffix(".rs").unwrap_or(rel);
    let rel = rel.strip_suffix("/mod").unwrap_or(rel);
    rel.split('/').map(str::to_owned).collect()
}

fn segments(path: &syn::Path) -> Vec<String> {
    path.segments.iter().map(|s| s.ident.to_string()).collect()
}

/// Tainted names of one file.
#[derive(Default)]
struct FileTaint {
    names: BTreeSet<String>,
    /// Names bound to the reqwest crate itself (`reqwest`, `extern crate reqwest as rq`).
    crate_aliases: BTreeSet<String>,
    /// Names bound to `reqwest::Error` (allowed in `impl From<_>`).
    error_aliases: BTreeSet<String>,
}

/// The taint of the whole family.
struct Taint {
    modules: Vec<Vec<String>>,
    files: Vec<FileTaint>,
    /// Local `macro_rules!` whose body names reqwest. Textual macro scope crosses files (a macro
    /// defined before `mod x;` is visible in `x`), so these are family-wide.
    macros: BTreeSet<String>,
}

impl Taint {
    fn collect(files: &[(String, syn::File)]) -> Taint {
        let base = || FileTaint {
            names: BTreeSet::from(["reqwest".to_owned()]),
            crate_aliases: BTreeSet::from(["reqwest".to_owned()]),
            error_aliases: BTreeSet::new(),
        };
        let mut taint = Taint {
            modules: files.iter().map(|(f, _)| module_path(f)).collect(),
            files: files.iter().map(|_| base()).collect(),
            macros: BTreeSet::new(),
        };
        loop {
            let mut changed = false;
            for (index, (_, ast)) in files.iter().enumerate() {
                let mut collector = Collector {
                    scope: Scope {
                        taint: &taint,
                        index,
                    },
                    found: FileTaint::default(),
                    macros: BTreeSet::new(),
                };
                collector.visit_file(ast);
                let (found, macros) = (collector.found, collector.macros);
                if let Some(own) = taint.files.get_mut(index) {
                    for (set, new) in [
                        (&mut own.names, found.names),
                        (&mut own.crate_aliases, found.crate_aliases),
                        (&mut own.error_aliases, found.error_aliases),
                    ] {
                        for name in new {
                            changed |= set.insert(name);
                        }
                    }
                }
                for name in macros {
                    changed |= taint.macros.insert(name);
                }
            }
            if !changed {
                return taint;
            }
        }
    }

    fn file_with_module(&self, module: &[String]) -> Option<usize> {
        self.modules.iter().position(|m| m.as_slice() == module)
    }
}

/// One file's view of the taint.
#[derive(Clone, Copy)]
struct Scope<'a> {
    taint: &'a Taint,
    index: usize,
}

impl<'a> Scope<'a> {
    fn own(&self) -> Option<&'a FileTaint> {
        self.taint.files.get(self.index)
    }

    fn has(&self, name: &str) -> bool {
        self.own().is_some_and(|f| f.names.contains(name))
    }

    /// The family file a `crate::`/`self::`/`super::` path reaches, and the segments after it.
    fn resolve<'p>(&self, segs: &'p [String]) -> Option<(usize, &'p [String])> {
        let current = self.taint.modules.get(self.index)?;
        let (first, mut rest) = segs.split_first()?;
        let mut module: Vec<String> = match first.as_str() {
            "crate" => Vec::new(),
            "self" => current.clone(),
            "super" => current.split_last().map(|(_, parent)| parent.to_vec())?,
            _ => return None,
        };
        while let Some((next, tail)) = rest.split_first()
            && next == "super"
        {
            module.pop();
            rest = tail;
        }
        let mut best = self.taint.file_with_module(&module);
        let mut used = 0;
        while let Some(next) = rest.get(used) {
            module.push(next.clone());
            match self.taint.file_with_module(&module) {
                Some(index) => {
                    best = Some(index);
                    used += 1;
                }
                None => break,
            }
        }
        best.map(|index| (index, rest.get(used..).unwrap_or_default()))
    }

    /// Does the path `segs` (with a leading `::` or not) name reqwest from this file?
    fn path_tainted(&self, leading_colon: bool, segs: &[String]) -> bool {
        let Some(first) = segs.first() else {
            return false;
        };
        if !leading_colon && matches!(first.as_str(), "crate" | "self" | "super") {
            return self.resolve(segs).is_some_and(|(index, rest)| {
                let names = self.taint.files.get(index).map(|f| &f.names);
                rest.iter().any(|s| names.is_some_and(|n| n.contains(s)))
            });
        }
        self.has(first)
    }

    /// Idents in raw tokens (macro bodies) that are tainted here.
    fn tokens_tainted(&self, tokens: TokenStream) -> bool {
        tokens.into_iter().any(|tree| match tree {
            TokenTree::Ident(ident) => self.has(&ident.to_string()),
            TokenTree::Group(group) => self.tokens_tainted(group.stream()),
            TokenTree::Punct(_) | TokenTree::Literal(_) => false,
        })
    }

    fn macro_tainted(&self, mac: &syn::Macro) -> bool {
        let last = mac.path.segments.last().map(|s| s.ident.to_string());
        last.is_some_and(|l| self.taint.macros.contains(&l))
            || self.tokens_tainted(mac.tokens.clone())
    }

    /// Runs `visit` with a path scanner and says whether it saw a tainted path or macro.
    fn scan(&self, visit: impl FnOnce(&mut PathScan<'a>)) -> bool {
        let mut scan = PathScan {
            scope: *self,
            found: false,
        };
        visit(&mut scan);
        scan.found
    }
}

/// Finds a tainted path (or macro) anywhere in the syntax it visits.
struct PathScan<'a> {
    scope: Scope<'a>,
    found: bool,
}

impl<'ast> Visit<'ast> for PathScan<'_> {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if self
            .scope
            .path_tainted(path.leading_colon.is_some(), &segments(path))
        {
            self.found = true;
        }
        visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if self.scope.macro_tainted(mac) {
            self.found = true;
        }
        visit::visit_macro(self, mac);
    }
}

/// One step of the taint fixed point for one file: what the file binds given the taint so far.
struct Collector<'a> {
    scope: Scope<'a>,
    found: FileTaint,
    macros: BTreeSet<String>,
}

impl Collector<'_> {
    fn use_tree(&mut self, tree: &syn::UseTree, leading_colon: bool, prefix: &mut Vec<String>) {
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.use_tree(&p.tree, leading_colon, prefix);
                prefix.pop();
            }
            syn::UseTree::Name(n) => {
                let name = n.ident.to_string();
                // `use a::b::{self}` binds `b`.
                let (path, bound) = if name == "self" {
                    (prefix.clone(), prefix.last().cloned().unwrap_or_default())
                } else {
                    (
                        [prefix.as_slice(), std::slice::from_ref(&name)].concat(),
                        name,
                    )
                };
                self.bind(leading_colon, &path, bound);
            }
            syn::UseTree::Rename(r) => {
                let name = r.ident.to_string();
                let path = if name == "self" {
                    prefix.clone()
                } else {
                    [prefix.as_slice(), &[name]].concat()
                };
                self.bind(leading_colon, &path, r.rename.to_string());
            }
            syn::UseTree::Glob(_) => {
                // `use super::*` (or any path to a family file) brings in that file's names.
                if !leading_colon
                    && let Some((index, rest)) = self.scope.resolve(prefix)
                    && rest.is_empty()
                    && let Some(names) = self.scope.taint.files.get(index).map(|f| &f.names)
                {
                    self.found.names.extend(names.iter().cloned());
                }
            }
            syn::UseTree::Group(g) => {
                for item in &g.items {
                    self.use_tree(item, leading_colon, prefix);
                }
            }
        }
    }

    /// `use path as bound`: taints `bound` when `path` names reqwest.
    fn bind(&mut self, leading_colon: bool, path: &[String], bound: String) {
        if bound.is_empty() || !self.scope.path_tainted(leading_colon, path) {
            return;
        }
        let aliases = self.scope.own().map(|f| &f.crate_aliases);
        let is_alias = |s: &String| aliases.is_some_and(|a| a.contains(s));
        match path {
            [krate] if is_alias(krate) => {
                self.found.crate_aliases.insert(bound.clone());
            }
            [krate, error] if is_alias(krate) && error == "Error" => {
                self.found.error_aliases.insert(bound.clone());
            }
            _ => {}
        }
        self.found.names.insert(bound);
    }
}

impl<'ast> Visit<'ast> for Collector<'_> {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.use_tree(&item.tree, item.leading_colon.is_some(), &mut Vec::new());
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        let name = item.ident.to_string();
        if self
            .scope
            .own()
            .is_some_and(|f| f.crate_aliases.contains(&name))
        {
            let bound = item
                .rename
                .as_ref()
                .map_or(name, |(_, rename)| rename.to_string());
            self.found.crate_aliases.insert(bound.clone());
            self.found.names.insert(bound);
        }
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        if self.scope.scan(|s| s.visit_type(&item.ty)) {
            self.found.names.insert(item.ident.to_string());
        }
        visit::visit_item_type(self, item);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.mac.path.is_ident("macro_rules")
            && let Some(ident) = &item.ident
            && self.scope.tokens_tainted(item.mac.tokens.clone())
        {
            self.found.names.insert(ident.to_string());
            self.macros.insert(ident.to_string());
        }
    }
}

/// The reporting pass over one file.
struct Checker<'a> {
    scope: Scope<'a>,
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

/// `#[path = ..]`, or a `cfg_attr` that can produce one.
fn is_path_attribute(attr: &syn::Attribute) -> bool {
    fn names_path(tokens: TokenStream) -> bool {
        tokens.into_iter().any(|tree| match tree {
            TokenTree::Ident(ident) => ident == "path",
            TokenTree::Group(group) => names_path(group.stream()),
            TokenTree::Punct(_) | TokenTree::Literal(_) => false,
        })
    }
    let path = attr.path();
    path.is_ident("path") || (path.is_ident("cfg_attr") && names_path(attr.meta.to_token_stream()))
}

impl Checker<'_> {
    fn report(&mut self, detail: String) {
        self.findings.push(Finding {
            file: self.file.to_owned(),
            rule: RULE,
            detail,
        });
    }

    /// Derives and attribute macros on an item that names reqwest (`tainted`, anywhere in it).
    fn check_attributes(&mut self, attrs: &[syn::Attribute], what: &str, tainted: bool) {
        if !tainted {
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
            if exposed && self.scope.scan(|s| s.visit_type(&field.ty)) {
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

    /// `From<reqwest::Error>`, the one trait impl whose surface may name reqwest.
    fn is_from_reqwest_error(&self, trait_path: &syn::Path) -> bool {
        let segs: Vec<&syn::PathSegment> = trait_path.segments.iter().collect();
        let Some((last, prefix)) = segs.split_last() else {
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
        if arg.qself.is_some() || arg.path.segments.iter().any(|s| !s.arguments.is_none()) {
            return false;
        }
        let Some(own) = self.scope.own() else {
            return false;
        };
        match segments(&arg.path).as_slice() {
            [krate, error] => own.crate_aliases.contains(krate) && error == "Error",
            [alias] => own.error_aliases.contains(alias),
            _ => false,
        }
    }

    /// A trait impl's surface: header, associated types and consts, method signatures, macros.
    fn impl_surface_tainted(&self, item: &syn::ItemImpl, trait_path: &syn::Path) -> bool {
        self.scope.scan(|s| {
            s.visit_generics(&item.generics);
            s.visit_path(trait_path);
            s.visit_type(&item.self_ty);
            for impl_item in &item.items {
                match impl_item {
                    syn::ImplItem::Const(c) => s.visit_type(&c.ty),
                    syn::ImplItem::Fn(f) => s.visit_signature(&f.sig),
                    syn::ImplItem::Type(t) => {
                        s.visit_generics(&t.generics);
                        s.visit_type(&t.ty);
                    }
                    syn::ImplItem::Macro(m) => s.visit_macro(&m.mac),
                    // Anything syn cannot read is surface too.
                    other => {
                        if s.scope.tokens_tainted(other.to_token_stream()) {
                            s.found = true;
                        }
                    }
                }
            }
        })
    }

    /// The use tree has a glob under a (non-relative) path that names reqwest.
    fn has_tainted_glob(
        &self,
        tree: &syn::UseTree,
        leading_colon: bool,
        prefix: &mut Vec<String>,
    ) -> bool {
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                let found = self.has_tainted_glob(&p.tree, leading_colon, prefix);
                prefix.pop();
                found
            }
            syn::UseTree::Glob(_) => {
                let relative = !leading_colon
                    && matches!(
                        prefix.first().map(String::as_str),
                        Some("crate" | "self" | "super")
                    );
                !relative && self.scope.path_tainted(leading_colon, prefix)
            }
            syn::UseTree::Group(g) => g
                .items
                .iter()
                .any(|t| self.has_tainted_glob(t, leading_colon, prefix)),
            syn::UseTree::Name(_) | syn::UseTree::Rename(_) => false,
        }
    }

    /// Some leaf of the use tree binds a name to a reqwest path.
    fn use_tree_tainted(
        &self,
        tree: &syn::UseTree,
        leading_colon: bool,
        prefix: &mut Vec<String>,
    ) -> bool {
        let leaf = |prefix: &[String], name: &syn::Ident| {
            if name == "self" {
                prefix.to_vec()
            } else {
                [prefix, &[name.to_string()]].concat()
            }
        };
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                let found = self.use_tree_tainted(&p.tree, leading_colon, prefix);
                prefix.pop();
                found
            }
            syn::UseTree::Name(n) => self
                .scope
                .path_tainted(leading_colon, &leaf(prefix, &n.ident)),
            syn::UseTree::Rename(r) => self
                .scope
                .path_tainted(leading_colon, &leaf(prefix, &r.ident)),
            syn::UseTree::Glob(_) => false,
            syn::UseTree::Group(g) => g
                .items
                .iter()
                .any(|t| self.use_tree_tainted(t, leading_colon, prefix)),
        }
    }
}

impl<'ast> Visit<'ast> for Checker<'_> {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let leading = item.leading_colon.is_some();
        if self.has_tainted_glob(&item.tree, leading, &mut Vec::new()) {
            self.report(
                "glob import from reqwest: the names it brings in cannot be tracked".to_owned(),
            );
        } else if is_exposed(&item.vis)
            && self.use_tree_tainted(&item.tree, leading, &mut Vec::new())
        {
            self.report(format!(
                "`{} use` re-exports a reqwest name",
                vis_text(&item.vis)
            ));
        }
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        let name = item.ident.to_string();
        if is_exposed(&item.vis)
            && self
                .scope
                .own()
                .is_some_and(|f| f.crate_aliases.contains(&name))
        {
            self.report(format!("`{} extern crate {name}`", vis_text(&item.vis)));
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.attrs.iter().any(is_path_attribute) {
            self.report(format!(
                "`#[path]` on `mod {}` pulls a file from outside the http family into it",
                item.ident
            ));
        }
        visit::visit_item_mod(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let what = format!("fn `{}`", item.sig.ident);
        if is_exposed(&item.vis) && self.scope.scan(|s| s.visit_signature(&item.sig)) {
            self.report(format!(
                "{what} is `{}` and its signature names reqwest",
                vis_text(&item.vis)
            ));
        }
        let tainted = self.scope.scan(|s| s.visit_item_fn(item));
        self.check_attributes(&item.attrs, &what, tainted);
        visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let what = format!("method `{}`", item.sig.ident);
        if is_exposed(&item.vis) && self.scope.scan(|s| s.visit_signature(&item.sig)) {
            self.report(format!(
                "{what} is `{}` and its signature names reqwest",
                vis_text(&item.vis)
            ));
        }
        let tainted = self.scope.scan(|s| s.visit_impl_item_fn(item));
        self.check_attributes(&item.attrs, &what, tainted);
        visit::visit_impl_item_fn(self, item);
    }

    fn visit_impl_item_const(&mut self, item: &'ast syn::ImplItemConst) {
        if is_exposed(&item.vis) && self.scope.scan(|s| s.visit_type(&item.ty)) {
            self.report(format!("associated const `{}` names reqwest", item.ident));
        }
        visit::visit_impl_item_const(self, item);
    }

    fn visit_impl_item_type(&mut self, item: &'ast syn::ImplItemType) {
        if is_exposed(&item.vis) && self.scope.scan(|s| s.visit_type(&item.ty)) {
            self.report(format!("associated type `{}` names reqwest", item.ident));
        }
        visit::visit_impl_item_type(self, item);
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        let owner = item.ident.to_string();
        self.check_fields(&item.fields, &owner, None);
        let tainted = self.scope.scan(|s| s.visit_item_struct(item));
        self.check_attributes(&item.attrs, &format!("struct `{owner}`"), tainted);
        visit::visit_item_struct(self, item);
    }

    fn visit_item_union(&mut self, item: &'ast syn::ItemUnion) {
        let owner = item.ident.to_string();
        let fields = syn::Fields::Named(item.fields.clone());
        self.check_fields(&fields, &owner, None);
        let tainted = self.scope.scan(|s| s.visit_item_union(item));
        self.check_attributes(&item.attrs, &format!("union `{owner}`"), tainted);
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
        let tainted = self.scope.scan(|s| s.visit_item_enum(item));
        self.check_attributes(&item.attrs, &format!("enum `{owner}`"), tainted);
        visit::visit_item_enum(self, item);
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        if is_exposed(&item.vis) && self.scope.scan(|s| s.visit_type(&item.ty)) {
            self.report(format!(
                "type `{}` is `{}` and names reqwest",
                item.ident,
                vis_text(&item.vis)
            ));
        }
        visit::visit_item_type(self, item);
    }

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        if is_exposed(&item.vis) && self.scope.scan(|s| s.visit_type(&item.ty)) {
            self.report(format!(
                "const `{}` is `{}` and its type names reqwest",
                item.ident,
                vis_text(&item.vis)
            ));
        }
        visit::visit_item_const(self, item);
    }

    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        if is_exposed(&item.vis) && self.scope.scan(|s| s.visit_type(&item.ty)) {
            self.report(format!(
                "static `{}` is `{}` and its type names reqwest",
                item.ident,
                vis_text(&item.vis)
            ));
        }
        visit::visit_item_static(self, item);
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        if is_exposed(&item.vis) && self.scope.scan(|s| s.visit_item_trait(item)) {
            self.report(format!(
                "trait `{}` is `{}` and names reqwest",
                item.ident,
                vis_text(&item.vis)
            ));
        }
        visit::visit_item_trait(self, item);
    }

    fn visit_item_trait_alias(&mut self, item: &'ast syn::ItemTraitAlias) {
        if is_exposed(&item.vis) && self.scope.scan(|s| s.visit_item_trait_alias(item)) {
            self.report(format!("trait alias `{}` names reqwest", item.ident));
        }
        visit::visit_item_trait_alias(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if let Some((trait_path, _)) = &item.trait_
            && self.impl_surface_tainted(item, trait_path)
            && !self.is_from_reqwest_error(trait_path)
        {
            self.report(format!(
                "`impl {} for {}` names reqwest in its surface; of trait impls only From<reqwest::Error> may",
                path_text(trait_path),
                item.self_ty.to_token_stream().to_string().replace(' ', "")
            ));
        }
        let tainted = self.scope.scan(|s| s.visit_item_impl(item));
        self.check_attributes(&item.attrs, "an impl", tainted);
        visit::visit_item_impl(self, item);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.mac.path.is_ident("macro_rules") {
            let exported = item.attrs.iter().any(|a| a.path().is_ident("macro_export"));
            if exported && self.scope.tokens_tainted(item.mac.tokens.clone()) {
                let name = item
                    .ident
                    .as_ref()
                    .map_or_else(String::new, ToString::to_string);
                self.report(format!("`#[macro_export]` macro `{name}` names reqwest"));
            }
        } else if self.scope.macro_tainted(&item.mac) {
            self.report(format!(
                "macro call `{}!` at item position names reqwest: its expansion cannot be checked",
                path_text(&item.mac.path)
            ));
        }
        // Not visit::visit_item_macro: visit_macro below would report the same call again.
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let last = mac.path.segments.last().map(|s| s.ident.to_string());
        if last.is_some_and(|l| self.scope.taint.macros.contains(&l)) {
            self.report(format!(
                "call of macro `{}!`, whose body names reqwest: its expansion cannot be checked",
                path_text(&mac.path)
            ));
        }
        visit::visit_macro(self, mac);
    }
}
