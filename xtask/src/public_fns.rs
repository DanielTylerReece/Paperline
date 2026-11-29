// SPDX-License-Identifier: AGPL-3.0-or-later
//! Lists the functions a library crate exposes, by reading its sources with `syn` and resolving
//! names the way rustc does for the cases that matter here.
//!
//! Counted (each needs a benchmark case or an exemption), when reachable from outside the crate
//! through `pub mod` chains and `pub use` re-exports (named, renamed and glob):
//! - free functions and `extern` block functions whose visibility is exactly `pub`, named by
//!   defining path (`crate::module::fn`);
//! - `pub` methods of inherent impls, named `crate::module::Type::method` (the self type resolved
//!   through `crate::`/`self::`/`super::`, `use` imports and type aliases; generics dropped);
//! - default-bodied methods of the crate's own traits, named `crate::module::Trait::method`;
//! - every method of an impl of one of the crate's own traits, named
//!   `<SelfType as crate::module::Trait>::method` (counted when the trait is reachable and the self
//!   type is reachable or not defined in the crate).
//!
//! Items are read wherever they are written: module files, inline modules, the initialisers of
//! `const`/`static` items, function bodies (an impl block is global wherever it appears), and the
//! items of item-position macro invocations whose tokens parse as items (`syn::File`, or impl and
//! trait items inside impls and traits).
//!
//! Not counted: `pub(crate)`/`pub(super)`/`pub(in ..)`/private items, anything under `#[cfg(test)]`,
//! `pub` items of private modules that are never re-exported, impls of std or other external
//! traits, and required trait methods without a body.
//!
//! Errors (the gate exits 2): `#[path]` or a `cfg_attr` that may set one on a module, a missing or
//! unparsable module file, item syntax `syn` keeps as `Verbatim`, an inherent impl whose self type
//! cannot be resolved, and (reported to the caller as [`OpaqueMacro`]) an item-position macro
//! invocation whose tokens are not items, including `include!` and empty invocations.
//!
//! Residuals a source scanner cannot close: attribute and derive macros are not expanded; macros
//! in statement or expression position are not read; `cfg` predicates other than `test` are not
//! evaluated (such items are counted); a `pub` method of a type that is reachable only as a value
//! (returned by a public function but never nameable) is not counted.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use syn::parse::{Parse, ParseStream, Parser};
use syn::{Attribute, ForeignItem, ImplItem, Item, Stmt, TraitItem, Type, UseTree, Visibility};

type ScopeId = usize;
type DefId = usize;

/// The crate root's module scope and its definition.
const ROOT: usize = 0;

/// An item-position macro invocation whose tokens are not items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaqueMacro {
    /// The file holding the invocation.
    pub file: PathBuf,
    /// The macro path as written, whitespace removed (`include`, `bitflags::bitflags`).
    pub mac: String,
}

/// What the scanner learned about one crate: its counted functions and how to resolve a path
/// written outside the crate.
pub struct CrateApi {
    ident: String,
    scopes: Vec<Scope>,
    defs: Vec<Def>,
    impls: Vec<ImplRec>,
    self_aliases: Vec<String>,
    entries: Vec<Entry>,
    /// Problems that make the gate fail with exit code 2.
    pub errors: Vec<String>,
    /// Item-position macro invocations whose items cannot be read.
    pub opaque: Vec<OpaqueMacro>,
}

/// Visibility of a binding: everywhere, or inside one module and its descendants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Vis {
    Public,
    Within(ScopeId),
}

#[derive(Clone, Debug)]
struct UsePath {
    leading_colon: bool,
    segs: Vec<String>,
}

enum Target {
    Def(DefId),
    Use(UsePath),
    Glob(UsePath),
}

struct Binding {
    name: String,
    vis: Vis,
    target: Target,
}

enum ScopeKind {
    /// `path` is `None` for a module that cannot be named (declared inside a block).
    Module {
        path: Option<Vec<String>>,
        parent: Option<ScopeId>,
        def: DefId,
    },
    Block {
        parent: ScopeId,
    },
}

struct Scope {
    kind: ScopeKind,
    bindings: Vec<Binding>,
    /// The module holds an item-position macro whose items cannot be read.
    opaque: bool,
}

enum Kind {
    Fn,
    Type,
    /// A type alias and its target when that is a path.
    Alias(Option<UsePath>),
    /// A trait and its default-bodied method names.
    Trait(Vec<String>),
    Mod(ScopeId),
}

struct Def {
    kind: Kind,
    name: String,
    scope: ScopeId,
}

struct ImplRec {
    scope: ScopeId,
    file: PathBuf,
    generics: Vec<String>,
    self_ty: Type,
    trait_: Option<syn::Path>,
    /// Method names and whether the method is exactly `pub`.
    methods: Vec<(String, bool)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Free(DefId),
    Inherent(DefId),
    Default(DefId),
    TraitImpl { tr: DefId, self_ty: Option<DefId> },
}

struct Entry {
    id: String,
    name: String,
    owner: Owner,
}

/// What a path names.
enum Res {
    Defs(Vec<DefId>),
    /// Not defined in this crate (a std prelude name or another crate).
    External,
    /// A module of this crate has no such name.
    Missing {
        module: Option<ScopeId>,
        name: String,
        last: bool,
    },
}

/// Bindings found for a name in one scope.
#[derive(Default)]
struct Found {
    defs: Vec<(DefId, Vis)>,
    /// An explicit `use` imports the name from outside the crate.
    external: bool,
    /// Not found, but a glob import from outside the crate may supply it.
    glob_external: bool,
}

/// Where the scanner is: the file being read and the directory its child modules live in.
struct Ctx {
    file: PathBuf,
    child_dir: PathBuf,
}

/// Lookups in progress, to stop on import cycles.
type Seen = HashSet<(ScopeId, String)>;

/// Scans the crate `crate_ident` whose library root is `lib_rs`.
pub fn scan(crate_ident: &str, lib_rs: &Path) -> CrateApi {
    let mut api = CrateApi {
        ident: crate_ident.to_owned(),
        scopes: vec![Scope {
            kind: ScopeKind::Module {
                path: Some(vec![crate_ident.to_owned()]),
                parent: None,
                def: ROOT,
            },
            bindings: Vec::new(),
            opaque: false,
        }],
        defs: vec![Def {
            kind: Kind::Mod(ROOT),
            name: crate_ident.to_owned(),
            scope: ROOT,
        }],
        impls: Vec::new(),
        self_aliases: Vec::new(),
        entries: Vec::new(),
        errors: Vec::new(),
        opaque: Vec::new(),
    };
    let dir = lib_rs.parent().unwrap_or(Path::new("."));
    api.scan_file(lib_rs, ROOT, dir);
    let methods = api.resolve_impls();
    api.build_entries(methods);
    api
}

impl CrateApi {
    /// Ids of the counted functions, sorted.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.id.as_str())
    }

    /// Number of counted functions.
    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// The id of counted function `index`.
    pub fn id(&self, index: usize) -> &str {
        &self.entries[index].id
    }

    /// The counted functions a path written outside the crate names (`pl_x::m::f`,
    /// `pl_x::m::Type::method`, `pl_x::m::Trait::method`; generic arguments already dropped).
    /// Any path that reaches the function counts: the defining path or a re-export.
    pub fn resolve(&self, path: &[String]) -> BTreeSet<usize> {
        let mut out = BTreeSet::new();
        let Some((first, rest)) = path.split_first() else {
            return out;
        };
        if *first != self.ident || rest.is_empty() {
            return out;
        }
        let mut containers = vec![ROOT];
        for (i, seg) in rest.iter().enumerate() {
            if i + 1 < rest.len() {
                let mut next = Vec::new();
                for &c in &containers {
                    if let Kind::Mod(m) = self.defs[c].kind {
                        for d in self.lookup(m, seg) {
                            next.push(self.as_type(d).unwrap_or(d));
                        }
                    }
                }
                containers = next;
                continue;
            }
            for &c in &containers {
                match &self.defs[c].kind {
                    Kind::Mod(m) => {
                        for d in self.lookup(*m, seg) {
                            out.extend(self.entries_where(seg, |o| o == Owner::Free(d)));
                        }
                    }
                    Kind::Type => {
                        let inherent = self.entries_where(seg, |o| o == Owner::Inherent(c));
                        if inherent.is_empty() {
                            out.extend(self.entries_where(seg, |o| {
                                matches!(o, Owner::TraitImpl { self_ty: Some(t), .. } if t == c)
                            }));
                        } else {
                            out.extend(inherent);
                        }
                    }
                    Kind::Trait(_) => out.extend(self.entries_where(seg, |o| {
                        o == Owner::Default(c)
                            || matches!(o, Owner::TraitImpl { tr, .. } if tr == c)
                    })),
                    _ => {}
                }
            }
        }
        out
    }

    fn entries_where(&self, name: &str, keep: impl Fn(Owner) -> bool) -> Vec<usize> {
        (0..self.entries.len())
            .filter(|&i| self.entries[i].name == name && keep(self.entries[i].owner))
            .collect()
    }

    // ---- scanning -------------------------------------------------------------------------

    fn scan_file(&mut self, file: &Path, module: ScopeId, child_dir: &Path) {
        let source = match std::fs::read_to_string(file) {
            Ok(source) => source,
            Err(e) => return self.errors.push(format!("reading {}: {e}", file.display())),
        };
        let ast = match syn::parse_file(&source) {
            Ok(ast) => ast,
            Err(e) => return self.errors.push(format!("parsing {}: {e}", file.display())),
        };
        if is_cfg_test(&ast.attrs) {
            return;
        }
        let ctx = Ctx {
            file: file.to_path_buf(),
            child_dir: child_dir.to_path_buf(),
        };
        for item in &ast.items {
            self.item(item, module, &ctx);
        }
    }

    fn item(&mut self, item: &Item, scope: ScopeId, ctx: &Ctx) {
        if is_cfg_test(item_attrs(item)) {
            return;
        }
        match item {
            Item::Fn(f) => {
                self.bind_def(scope, &f.vis, &f.sig.ident, Kind::Fn);
                self.block(&f.block.stmts, scope, ctx);
            }
            Item::ForeignMod(foreign) => {
                for fi in &foreign.items {
                    if let ForeignItem::Fn(f) = fi
                        && !is_cfg_test(&f.attrs)
                    {
                        self.bind_def(scope, &f.vis, &f.sig.ident, Kind::Fn);
                    }
                }
            }
            Item::Struct(s) => {
                self.bind_def(scope, &s.vis, &s.ident, Kind::Type);
                self.tokens(item.to_token_stream(), scope, ctx);
            }
            Item::Enum(e) => {
                self.bind_def(scope, &e.vis, &e.ident, Kind::Type);
                self.tokens(item.to_token_stream(), scope, ctx);
            }
            Item::Union(u) => {
                self.bind_def(scope, &u.vis, &u.ident, Kind::Type);
                self.tokens(item.to_token_stream(), scope, ctx);
            }
            Item::Type(t) => {
                let target = type_path(&t.ty);
                self.bind_def(scope, &t.vis, &t.ident, Kind::Alias(target));
                self.tokens(item.to_token_stream(), scope, ctx);
            }
            Item::Trait(t) => {
                let mut defaults = Vec::new();
                self.trait_items(&t.items, &mut defaults, scope, ctx);
                self.bind_def(scope, &t.vis, &t.ident, Kind::Trait(defaults));
            }
            Item::Impl(imp) => {
                let mut methods = Vec::new();
                self.impl_items(&imp.items, &mut methods, scope, ctx);
                self.tokens(imp.self_ty.to_token_stream(), scope, ctx);
                self.impls.push(ImplRec {
                    scope,
                    file: ctx.file.clone(),
                    generics: imp
                        .generics
                        .type_params()
                        .map(|p| p.ident.to_string())
                        .collect(),
                    self_ty: (*imp.self_ty).clone(),
                    trait_: imp.trait_.as_ref().map(|(path, _)| path.clone()),
                    methods,
                });
            }
            Item::Mod(m) => self.module(m, scope, ctx),
            Item::Use(u) => {
                let vis = self.vis(&u.vis, scope);
                let mut prefix = Vec::new();
                self.bind_use(scope, vis, &u.tree, &mut prefix, u.leading_colon.is_some());
            }
            Item::ExternCrate(e) => {
                if e.ident == "self"
                    && let Some((_, alias)) = &e.rename
                {
                    self.self_aliases.push(alias.to_string());
                }
            }
            Item::Macro(m) => {
                // `macro_rules!` definitions produce no items; invocations in blocks are
                // statement-position macros, which are not read.
                if m.ident.is_none() && matches!(self.scopes[scope].kind, ScopeKind::Module { .. })
                {
                    match parse_items::<File>(&m.mac.tokens) {
                        Some(file) => {
                            for inner in &file.0.items {
                                self.item(inner, scope, ctx);
                            }
                        }
                        None => self.opaque(&m.mac, scope, ctx),
                    }
                }
            }
            Item::Verbatim(tokens) => self.unreadable(tokens, ctx),
            Item::Const(_) | Item::Static(_) | Item::TraitAlias(_) => {
                self.tokens(item.to_token_stream(), scope, ctx);
            }
            other => self.unreadable(&other.to_token_stream(), ctx),
        }
    }

    fn trait_items(
        &mut self,
        items: &[TraitItem],
        defaults: &mut Vec<String>,
        scope: ScopeId,
        ctx: &Ctx,
    ) {
        for item in items {
            match item {
                TraitItem::Fn(f) => {
                    if !is_cfg_test(&f.attrs)
                        && let Some(body) = &f.default
                    {
                        defaults.push(f.sig.ident.to_string());
                        self.block(&body.stmts, scope, ctx);
                    }
                }
                TraitItem::Macro(m) => {
                    if !is_cfg_test(&m.attrs) {
                        match parse_items::<Many<TraitItem>>(&m.mac.tokens) {
                            Some(inner) => self.trait_items(&inner.0, defaults, scope, ctx),
                            None => self.opaque(&m.mac, scope, ctx),
                        }
                    }
                }
                TraitItem::Const(c) => {
                    if !is_cfg_test(&c.attrs) {
                        self.tokens(item.to_token_stream(), scope, ctx);
                    }
                }
                TraitItem::Type(t) => {
                    if !is_cfg_test(&t.attrs) {
                        self.tokens(item.to_token_stream(), scope, ctx);
                    }
                }
                TraitItem::Verbatim(tokens) => self.unreadable(tokens, ctx),
                other => self.unreadable(&other.to_token_stream(), ctx),
            }
        }
    }

    fn impl_items(
        &mut self,
        items: &[ImplItem],
        methods: &mut Vec<(String, bool)>,
        scope: ScopeId,
        ctx: &Ctx,
    ) {
        for item in items {
            match item {
                ImplItem::Fn(f) => {
                    if !is_cfg_test(&f.attrs) {
                        methods.push((f.sig.ident.to_string(), is_pub(&f.vis)));
                        self.block(&f.block.stmts, scope, ctx);
                    }
                }
                ImplItem::Macro(m) => {
                    if !is_cfg_test(&m.attrs) {
                        match parse_items::<Many<ImplItem>>(&m.mac.tokens) {
                            Some(inner) => self.impl_items(&inner.0, methods, scope, ctx),
                            None => self.opaque(&m.mac, scope, ctx),
                        }
                    }
                }
                ImplItem::Const(c) => {
                    if !is_cfg_test(&c.attrs) {
                        self.tokens(item.to_token_stream(), scope, ctx);
                    }
                }
                ImplItem::Type(t) => {
                    if !is_cfg_test(&t.attrs) {
                        self.tokens(item.to_token_stream(), scope, ctx);
                    }
                }
                ImplItem::Verbatim(tokens) => self.unreadable(tokens, ctx),
                other => self.unreadable(&other.to_token_stream(), ctx),
            }
        }
    }

    fn module(&mut self, m: &syn::ItemMod, scope: ScopeId, ctx: &Ctx) {
        let file = ctx.file.display();
        let name = m.ident.to_string();
        if m.attrs.iter().any(|a| a.path().is_ident("path")) {
            return self
                .errors
                .push(format!("{file}: #[path] on `mod {name}` is not supported"));
        }
        if m.attrs.iter().any(cfg_attr_sets_path) {
            return self.errors.push(format!(
                "{file}: #[cfg_attr(.., path = ..)] on `mod {name}` is not supported: cannot tell which file is compiled"
            ));
        }
        let path = match &self.scopes[scope].kind {
            ScopeKind::Module {
                path: Some(path), ..
            } => Some(with(path, &name)),
            _ => None,
        };
        let parent = self.module_of(scope);
        let child = self.scopes.len();
        let def = self.defs.len();
        self.scopes.push(Scope {
            kind: ScopeKind::Module {
                path,
                parent: Some(parent),
                def,
            },
            bindings: Vec::new(),
            opaque: false,
        });
        self.bind_def(scope, &m.vis, &m.ident, Kind::Mod(child));
        let grandchild_dir = ctx.child_dir.join(&name);
        match &m.content {
            Some((_, items)) => {
                let inner = Ctx {
                    file: ctx.file.clone(),
                    child_dir: grandchild_dir,
                };
                for item in items {
                    self.item(item, child, &inner);
                }
            }
            None => {
                if !matches!(self.scopes[scope].kind, ScopeKind::Module { .. }) {
                    return self.errors.push(format!(
                        "{file}: out-of-line `mod {name};` inside a block is not supported"
                    ));
                }
                let flat = ctx.child_dir.join(format!("{name}.rs"));
                let nested = grandchild_dir.join("mod.rs");
                let module_file = if flat.is_file() {
                    flat
                } else if nested.is_file() {
                    nested
                } else {
                    return self
                        .errors
                        .push(format!("{file}: no file for `mod {name}`"));
                };
                self.scan_file(&module_file, child, &grandchild_dir);
            }
        }
    }

    /// Reads the items in a block (a function body, or a block inside an expression).
    fn block(&mut self, stmts: &[Stmt], parent: ScopeId, ctx: &Ctx) {
        let scope = self.scopes.len();
        self.scopes.push(Scope {
            kind: ScopeKind::Block { parent },
            bindings: Vec::new(),
            opaque: false,
        });
        for stmt in stmts {
            match stmt {
                Stmt::Item(item) => self.item(item, scope, ctx),
                Stmt::Macro(_) => {}
                other => self.tokens(other.to_token_stream(), scope, ctx),
            }
        }
    }

    /// Finds blocks inside arbitrary tokens (expressions, types, field lists) and reads their
    /// items. Macro arguments are skipped.
    fn tokens(&mut self, tokens: TokenStream, scope: ScopeId, ctx: &Ctx) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        for (i, tree) in trees.iter().enumerate() {
            let TokenTree::Group(group) = tree else {
                continue;
            };
            let macro_args = i >= 2
                && matches!(&trees[i - 1], TokenTree::Punct(p) if p.as_char() == '!')
                && matches!(&trees[i - 2], TokenTree::Ident(id) if !is_keyword(&id.to_string()));
            if macro_args {
                continue;
            }
            if group.delimiter() == Delimiter::Brace
                && let Ok(stmts) = syn::Block::parse_within.parse2(group.stream())
            {
                self.block(&stmts, scope, ctx);
            } else {
                self.tokens(group.stream(), scope, ctx);
            }
        }
    }

    fn opaque(&mut self, mac: &syn::Macro, scope: ScopeId, ctx: &Ctx) {
        self.opaque.push(OpaqueMacro {
            file: ctx.file.clone(),
            mac: compact(&mac.path.to_token_stream()),
        });
        let module = self.module_of(scope);
        self.scopes[module].opaque = true;
    }

    fn unreadable(&mut self, tokens: &TokenStream, ctx: &Ctx) {
        self.errors.push(format!(
            "{}: item syntax the scanner cannot read: `{}`",
            ctx.file.display(),
            tidy(&tokens.to_string())
        ));
    }

    fn bind_def(&mut self, scope: ScopeId, vis: &Visibility, ident: &syn::Ident, kind: Kind) {
        let vis = self.vis(vis, scope);
        let name = ident.to_string();
        let id = self.defs.len();
        self.defs.push(Def {
            kind,
            name: name.clone(),
            scope,
        });
        self.scopes[scope].bindings.push(Binding {
            name,
            vis,
            target: Target::Def(id),
        });
    }

    fn bind_use(
        &mut self,
        scope: ScopeId,
        vis: Vis,
        tree: &UseTree,
        prefix: &mut Vec<String>,
        leading_colon: bool,
    ) {
        let path = |segs: Vec<String>| UsePath {
            leading_colon,
            segs,
        };
        let (name, target) = match tree {
            UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.bind_use(scope, vis, &p.tree, prefix, leading_colon);
                prefix.pop();
                return;
            }
            UseTree::Group(g) => {
                for inner in &g.items {
                    self.bind_use(scope, vis, inner, prefix, leading_colon);
                }
                return;
            }
            UseTree::Name(n) if n.ident == "self" => match prefix.last() {
                Some(last) => (last.clone(), Target::Use(path(prefix.clone()))),
                None => return,
            },
            UseTree::Name(n) => (
                n.ident.to_string(),
                Target::Use(path(with(prefix, &n.ident.to_string()))),
            ),
            UseTree::Rename(r) => {
                let segs = if r.ident == "self" {
                    prefix.clone()
                } else {
                    with(prefix, &r.ident.to_string())
                };
                (r.rename.to_string(), Target::Use(path(segs)))
            }
            UseTree::Glob(_) => (String::new(), Target::Glob(path(prefix.clone()))),
        };
        self.scopes[scope]
            .bindings
            .push(Binding { name, vis, target });
    }

    fn vis(&self, vis: &Visibility, scope: ScopeId) -> Vis {
        let module = self.module_of(scope);
        match vis {
            Visibility::Public(_) => Vis::Public,
            Visibility::Inherited => Vis::Within(module),
            Visibility::Restricted(r) if r.path.is_ident("self") => Vis::Within(module),
            Visibility::Restricted(r) if r.path.is_ident("super") => {
                Vis::Within(self.parent_module(module).unwrap_or(module))
            }
            Visibility::Restricted(_) => Vis::Within(ROOT),
        }
    }

    // ---- resolution -----------------------------------------------------------------------

    fn module_of(&self, mut scope: ScopeId) -> ScopeId {
        while let ScopeKind::Block { parent } = self.scopes[scope].kind {
            scope = parent;
        }
        scope
    }

    fn parent_module(&self, module: ScopeId) -> Option<ScopeId> {
        match self.scopes[module].kind {
            ScopeKind::Module { parent, .. } => parent,
            ScopeKind::Block { parent } => Some(self.module_of(parent)),
        }
    }

    fn module_def(&self, module: ScopeId) -> DefId {
        match self.scopes[module].kind {
            ScopeKind::Module { def, .. } => def,
            ScopeKind::Block { .. } => unreachable!("blocks have no definition"),
        }
    }

    /// True when a binding with visibility `vis` can be named from module `from`.
    fn visible(&self, vis: Vis, from: ScopeId) -> bool {
        let Vis::Within(module) = vis else {
            return true;
        };
        let mut at = Some(from);
        while let Some(m) = at {
            if m == module {
                return true;
            }
            at = self.parent_module(m);
        }
        false
    }

    fn vis_min(&self, a: Vis, b: Vis) -> Vis {
        match (a, b) {
            (Vis::Public, other) | (other, Vis::Public) => other,
            (Vis::Within(x), Vis::Within(y)) => {
                if self.visible(Vis::Within(x), y) {
                    Vis::Within(y)
                } else {
                    Vis::Within(x)
                }
            }
        }
    }

    /// Definitions bound to `name` in a module, ignoring privacy (the code compiles).
    fn lookup(&self, module: ScopeId, name: &str) -> Vec<DefId> {
        let found = self.bindings(module, name, &mut Seen::new());
        found.defs.into_iter().map(|(d, _)| d).collect()
    }

    /// The bindings of `name` in `scope`: its own items and `use` imports, else what its glob
    /// imports bring in (only names visible to the importing module).
    fn bindings(&self, scope: ScopeId, name: &str, seen: &mut Seen) -> Found {
        let mut found = Found::default();
        if !seen.insert((scope, name.to_owned())) {
            return found;
        }
        let mut explicit = false;
        for b in self.scopes[scope]
            .bindings
            .iter()
            .filter(|b| b.name == name)
        {
            match &b.target {
                Target::Def(d) => {
                    explicit = true;
                    found.defs.push((*d, b.vis));
                }
                Target::Use(path) => {
                    explicit = true;
                    match self.resolve_in(scope, path, seen) {
                        Res::Defs(defs) => found.defs.extend(defs.into_iter().map(|d| (d, b.vis))),
                        Res::External | Res::Missing { .. } => found.external = true,
                    }
                }
                Target::Glob(_) => {}
            }
        }
        if !explicit {
            let importer = self.module_of(scope);
            for b in &self.scopes[scope].bindings {
                let Target::Glob(path) = &b.target else {
                    continue;
                };
                match self.resolve_in(scope, path, seen) {
                    Res::Defs(targets) => {
                        for t in targets {
                            if let Kind::Mod(m) = self.defs[t].kind {
                                for (d, vis) in self.bindings(m, name, seen).defs {
                                    if self.visible(vis, importer) {
                                        found.defs.push((d, self.vis_min(b.vis, vis)));
                                    }
                                }
                            }
                        }
                    }
                    Res::External | Res::Missing { .. } => found.glob_external = true,
                }
            }
            if !found.defs.is_empty() {
                found.glob_external = false;
            }
        }
        seen.remove(&(scope, name.to_owned()));
        found
    }

    /// Resolves a path written in `scope` (a `use` path, an impl's self type or trait).
    fn resolve_in(&self, scope: ScopeId, path: &UsePath, seen: &mut Seen) -> Res {
        let Some(first) = path.segs.first() else {
            return Res::External;
        };
        let module = self.module_of(scope);
        let mut current = if path.leading_colon {
            if self.self_aliases.contains(first) {
                vec![ROOT]
            } else {
                return Res::External;
            }
        } else {
            match first.as_str() {
                "crate" => vec![ROOT],
                "self" => vec![self.module_def(module)],
                "super" => match self.parent_module(module) {
                    Some(parent) => vec![self.module_def(parent)],
                    None => {
                        return Res::Missing {
                            module: Some(module),
                            name: first.clone(),
                            last: path.segs.len() == 1,
                        };
                    }
                },
                _ => {
                    let mut at = scope;
                    loop {
                        let found = self.bindings(at, first, seen);
                        if !found.defs.is_empty() {
                            break found.defs.into_iter().map(|(d, _)| d).collect();
                        }
                        if found.external {
                            return Res::External;
                        }
                        match self.scopes[at].kind {
                            ScopeKind::Block { parent } => at = parent,
                            ScopeKind::Module { .. } if self.self_aliases.contains(first) => {
                                break vec![ROOT];
                            }
                            ScopeKind::Module { .. } => return Res::External,
                        }
                    }
                }
            }
        };
        for (i, seg) in path.segs.iter().enumerate().skip(1) {
            let mut next = Vec::new();
            let mut external = false;
            let mut container = None;
            for &c in &current {
                let Kind::Mod(m) = self.defs[c].kind else {
                    continue;
                };
                container = Some(m);
                match seg.as_str() {
                    "self" => next.push(c),
                    "super" => next.extend(self.parent_module(m).map(|p| self.module_def(p))),
                    _ => {
                        let found = self.bindings(m, seg, seen);
                        external |= found.external || found.glob_external;
                        next.extend(found.defs.into_iter().map(|(d, _)| d));
                    }
                }
            }
            if next.is_empty() {
                if external {
                    return Res::External;
                }
                return Res::Missing {
                    module: container,
                    name: seg.clone(),
                    last: i + 1 == path.segs.len(),
                };
            }
            current = next;
        }
        Res::Defs(current)
    }

    /// The type a definition names: itself for a type, the target for a type alias.
    fn as_type(&self, def: DefId) -> Option<DefId> {
        let mut def = def;
        for _ in 0..16 {
            match &self.defs[def].kind {
                Kind::Type => return Some(def),
                Kind::Alias(Some(target)) => {
                    let Res::Defs(defs) =
                        self.resolve_in(self.defs[def].scope, target, &mut Seen::new())
                    else {
                        return None;
                    };
                    def = *defs.first()?;
                }
                _ => return None,
            }
        }
        None
    }

    fn def_path(&self, def: DefId) -> Option<String> {
        if def == ROOT {
            return Some(self.ident.clone());
        }
        match &self.scopes[self.defs[def].scope].kind {
            ScopeKind::Module {
                path: Some(path), ..
            } => Some(with(path, &self.defs[def].name).join("::")),
            _ => None,
        }
    }

    /// A type the scanner cannot see because an unreadable macro in `module` defines it.
    fn phantom(&mut self, module: ScopeId, name: &str) -> DefId {
        let existing = self.scopes[module]
            .bindings
            .iter()
            .find_map(|b| match b.target {
                Target::Def(d) if b.name == name && matches!(self.defs[d].kind, Kind::Type) => {
                    Some(d)
                }
                _ => None,
            });
        if let Some(d) = existing {
            return d;
        }
        let id = self.defs.len();
        self.defs.push(Def {
            kind: Kind::Type,
            name: name.to_owned(),
            scope: module,
        });
        self.scopes[module].bindings.push(Binding {
            name: name.to_owned(),
            vis: Vis::Public,
            target: Target::Def(id),
        });
        id
    }

    /// Resolves every impl's self type and trait; returns (method name, owner, self type text).
    fn resolve_impls(&mut self) -> Vec<(String, Owner, String)> {
        let mut methods = Vec::new();
        for i in 0..self.impls.len() {
            match self.impls[i].trait_.clone() {
                None => match self.inherent_self(i) {
                    Ok(ty) => {
                        for (name, public) in &self.impls[i].methods {
                            if *public {
                                methods.push((name.clone(), Owner::Inherent(ty), String::new()));
                            }
                        }
                    }
                    Err(e) => self.errors.push(e),
                },
                Some(trait_path) => {
                    let Some(tr) = self.own_trait(i, &trait_path) else {
                        continue;
                    };
                    let rec = &self.impls[i];
                    let self_local = self.local_self_type(rec);
                    let text = match self_local.and_then(|t| self.def_path(t)) {
                        Some(path) => format!("{path}{}", type_args(&rec.self_ty)),
                        None => tidy(&rec.self_ty.to_token_stream().to_string()),
                    };
                    for (name, _) in &rec.methods {
                        let owner = Owner::TraitImpl {
                            tr,
                            self_ty: self_local,
                        };
                        methods.push((name.clone(), owner, text.clone()));
                    }
                }
            }
        }
        methods
    }

    fn inherent_self(&mut self, i: usize) -> Result<DefId, String> {
        let rec = &self.impls[i];
        let file = rec.file.display().to_string();
        let shown = tidy(&rec.self_ty.to_token_stream().to_string());
        let Some(path) = type_path(&rec.self_ty) else {
            return Err(format!(
                "{file}: inherent impl on a non-path type `{shown}`"
            ));
        };
        let scope = rec.scope;
        let unresolved =
            || format!("{file}: cannot resolve the self type `{shown}` of an inherent impl");
        match self.resolve_in(scope, &path, &mut Seen::new()) {
            Res::Defs(defs) => defs
                .into_iter()
                .find_map(|d| self.as_type(d))
                .ok_or_else(unresolved),
            Res::External if path.segs.len() == 1 && self.scopes[self.module_of(scope)].opaque => {
                let module = self.module_of(scope);
                Ok(self.phantom(module, &path.segs[0]))
            }
            Res::Missing {
                module: Some(module),
                name,
                last: true,
            } if self.scopes[module].opaque => Ok(self.phantom(module, &name)),
            _ => Err(unresolved()),
        }
    }

    /// The crate's own trait an impl implements, or `None` for an external trait.
    fn own_trait(&mut self, i: usize, trait_path: &syn::Path) -> Option<DefId> {
        let rec = &self.impls[i];
        let path = UsePath {
            leading_colon: trait_path.leading_colon.is_some(),
            segs: idents(trait_path),
        };
        let shown = compact(&trait_path.to_token_stream());
        let file = rec.file.display().to_string();
        match self.resolve_in(rec.scope, &path, &mut Seen::new()) {
            Res::Defs(defs) => {
                let tr = defs
                    .into_iter()
                    .find(|&d| matches!(self.defs[d].kind, Kind::Trait(_)));
                if tr.is_none() {
                    self.errors.push(format!(
                        "{file}: `{shown}` in `impl {shown} for ..` is not a trait"
                    ));
                }
                tr
            }
            Res::External => None,
            Res::Missing { module, .. } => {
                if !module.is_some_and(|m| self.scopes[m].opaque) {
                    self.errors.push(format!(
                        "{file}: cannot resolve the trait `{shown}` of an impl"
                    ));
                }
                None
            }
        }
    }

    /// The crate-local type an impl's self type names, if it names one.
    fn local_self_type(&self, rec: &ImplRec) -> Option<DefId> {
        let path = type_path(&rec.self_ty)?;
        if path.segs.len() == 1 && rec.generics.contains(&path.segs[0]) {
            return None;
        }
        match self.resolve_in(rec.scope, &path, &mut Seen::new()) {
            Res::Defs(defs) => defs.into_iter().find_map(|d| self.as_type(d)),
            _ => None,
        }
    }

    // ---- reachability ---------------------------------------------------------------------

    /// Definitions reachable from outside the crate through `pub` names.
    fn reachable(&self) -> HashSet<DefId> {
        let mut reached = HashSet::from([ROOT]);
        let mut done = HashSet::new();
        let mut queue = vec![ROOT];
        while let Some(module) = queue.pop() {
            if !done.insert(module) {
                continue;
            }
            for b in &self.scopes[module].bindings {
                if b.vis != Vis::Public {
                    continue;
                }
                let targets = match &b.target {
                    Target::Def(d) => vec![*d],
                    Target::Use(path) => match self.resolve_in(module, path, &mut Seen::new()) {
                        Res::Defs(defs) => defs,
                        _ => Vec::new(),
                    },
                    Target::Glob(path) => {
                        // A glob re-export publishes the target module's `pub` names.
                        if let Res::Defs(defs) = self.resolve_in(module, path, &mut Seen::new()) {
                            for d in defs {
                                if let Kind::Mod(m) = self.defs[d].kind {
                                    queue.push(m);
                                }
                            }
                        }
                        continue;
                    }
                };
                for d in targets {
                    if reached.insert(d)
                        && let Kind::Mod(m) = self.defs[d].kind
                    {
                        queue.push(m);
                    }
                }
            }
        }
        let aliased: Vec<DefId> = reached
            .iter()
            .filter(|&&d| matches!(self.defs[d].kind, Kind::Alias(_)))
            .filter_map(|&d| self.as_type(d))
            .collect();
        reached.extend(aliased);
        reached
    }

    fn build_entries(&mut self, methods: Vec<(String, Owner, String)>) {
        let reached = self.reachable();
        let mut entries = Vec::new();
        for (d, def) in self.defs.iter().enumerate() {
            if !reached.contains(&d) {
                continue;
            }
            match &def.kind {
                Kind::Fn => entries.extend(self.def_path(d).map(|id| Entry {
                    id,
                    name: def.name.clone(),
                    owner: Owner::Free(d),
                })),
                Kind::Trait(defaults) => {
                    let Some(path) = self.def_path(d) else {
                        continue;
                    };
                    for name in defaults {
                        entries.push(Entry {
                            id: format!("{path}::{name}"),
                            name: name.clone(),
                            owner: Owner::Default(d),
                        });
                    }
                }
                _ => {}
            }
        }
        for (name, owner, self_text) in methods {
            let id = match owner {
                Owner::Inherent(ty) if reached.contains(&ty) => {
                    self.def_path(ty).map(|path| format!("{path}::{name}"))
                }
                Owner::TraitImpl { tr, self_ty }
                    if reached.contains(&tr) && self_ty.is_none_or(|t| reached.contains(&t)) =>
                {
                    self.def_path(tr)
                        .map(|path| format!("<{self_text} as {path}>::{name}"))
                }
                _ => None,
            };
            if let Some(id) = id {
                entries.push(Entry { id, name, owner });
            }
        }
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        self.entries = entries;
    }
}

/// `syn::File` as a parse target for macro tokens.
struct File(syn::File);

impl Parse for File {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse().map(File)
    }
}

/// Zero or more `T` filling the whole input.
struct Many<T>(Vec<T>);

impl<T: Parse> Parse for Many<T> {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut items = Vec::new();
        while !input.is_empty() {
            items.push(input.parse()?);
        }
        Ok(Many(items))
    }
}

/// Parses macro tokens as items; `None` when they are empty, produce nothing or do not parse.
fn parse_items<T: Parse + HasItems>(tokens: &TokenStream) -> Option<T> {
    let parsed: T = syn::parse2(tokens.clone()).ok()?;
    (!parsed.is_empty()).then_some(parsed)
}

trait HasItems {
    fn is_empty(&self) -> bool;
}

impl HasItems for File {
    fn is_empty(&self) -> bool {
        self.0.items.is_empty()
    }
}

impl<T> HasItems for Many<T> {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::ExternCrate(i) => &i.attrs,
        Item::Fn(i) => &i.attrs,
        Item::ForeignMod(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::TraitAlias(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        _ => &[],
    }
}

fn is_pub(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test")
    })
}

/// True for a `cfg_attr` that may expand to `path = ..` (at any nesting depth).
fn cfg_attr_sets_path(attr: &Attribute) -> bool {
    fn sets_path(tokens: TokenStream) -> bool {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        trees.iter().enumerate().any(|(i, tree)| match tree {
            TokenTree::Ident(id) => {
                id == "path"
                    && matches!(trees.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '=')
            }
            TokenTree::Group(g) => sets_path(g.stream()),
            _ => false,
        })
    }
    attr.path().is_ident("cfg_attr") && sets_path(attr.meta.to_token_stream())
}

/// The path of a path type, generic arguments dropped (`a::B<T>` → `a::B`).
fn type_path(ty: &Type) -> Option<UsePath> {
    match ty {
        Type::Path(tp) if tp.qself.is_none() => Some(UsePath {
            leading_colon: tp.path.leading_colon.is_some(),
            segs: idents(&tp.path),
        }),
        Type::Paren(inner) => type_path(&inner.elem),
        Type::Group(inner) => type_path(&inner.elem),
        _ => None,
    }
}

/// The generic arguments of a path type's last segment as written (`<T>`), or nothing.
fn type_args(ty: &Type) -> String {
    match ty {
        Type::Path(tp) => tp
            .path
            .segments
            .last()
            .map(|s| tidy(&s.arguments.to_token_stream().to_string()))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn idents(path: &syn::Path) -> Vec<String> {
    path.segments.iter().map(|s| s.ident.to_string()).collect()
}

fn with(prefix: &[String], name: &str) -> Vec<String> {
    let mut v = prefix.to_vec();
    v.push(name.to_owned());
    v
}

/// Token text with all whitespace removed.
fn compact(tokens: &TokenStream) -> String {
    tokens.to_string().split_whitespace().collect()
}

/// Token text with whitespace kept only between two word characters (`& 'a str` → `&'a str`).
fn tidy(text: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::new();
    let mut pending_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && out.chars().next_back().is_some_and(word) && word(c) {
            out.push(' ');
        }
        pending_space = false;
        out.push(c);
    }
    out
}

/// Rust keywords that may precede `!` without forming a macro invocation (`if !(..)`).
pub fn is_keyword(word: &str) -> bool {
    matches!(
        word,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "else"
            | "for"
            | "if"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "move"
            | "mut"
            | "ref"
            | "return"
            | "static"
            | "unsafe"
            | "where"
            | "while"
            | "yield"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn write(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    /// Writes `files` below a temporary `src/` and returns the directory guard and `src/lib.rs`.
    fn crate_with(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        for (rel, body) in files {
            write(&src, rel, body);
        }
        let lib = src.join("lib.rs");
        (dir, lib)
    }

    /// The ids of a crate's counted functions, or every problem the scan found.
    fn public_fns(crate_ident: &str, lib_rs: &Path) -> Result<BTreeSet<String>, String> {
        let api = scan(crate_ident, lib_rs);
        let mut problems = api.errors.clone();
        problems.extend(api.opaque.iter().map(|m| {
            format!(
                "{}: macro `{}!` has no readable items",
                m.file.display(),
                m.mac
            )
        }));
        if problems.is_empty() {
            Ok(api.ids().map(str::to_owned).collect())
        } else {
            Err(problems.join("\n"))
        }
    }

    fn ids(files: &[(&str, &str)]) -> BTreeSet<String> {
        let (_dir, lib) = crate_with(files);
        public_fns("pl_x", &lib).unwrap()
    }

    fn error(files: &[(&str, &str)]) -> String {
        let (_dir, lib) = crate_with(files);
        public_fns("pl_x", &lib).unwrap_err()
    }

    #[test]
    fn collects_pub_fns_and_inherent_methods_across_module_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(
            &src,
            "lib.rs",
            "pub mod a;\nmod b;\npub fn top() {}\nfn private() {}\npub(crate) fn internal() {}\n",
        );
        write(
            &src,
            "a.rs",
            "pub mod deep;\npub struct T;\nimpl T { pub fn m(&self) {} fn n(&self) {} }\nimpl Default for T { fn default() -> Self { T } }\n",
        );
        write(
            &src,
            "a/deep.rs",
            "pub const fn c() -> u8 { 1 }\npub async fn later() {}\n",
        );
        write(
            &src,
            "b/mod.rs",
            "pub fn in_private_module() {}\nmod inline { pub fn x() {} }\n",
        );
        let found = public_fns("pl_x", &src.join("lib.rs")).unwrap();
        // `b` is private and re-exports nothing, so its `pub fn`s are internal (user decision).
        assert_eq!(
            found,
            set(&[
                "pl_x::a::T::m",
                "pl_x::a::deep::c",
                "pl_x::a::deep::later",
                "pl_x::top",
            ])
        );
    }

    #[test]
    fn skips_cfg_test_items_and_uncounted_trait_items() {
        // Each trait below has a method a careless scanner would count: a required method of a
        // pub trait (no body), default bodies of a private, a pub(crate) and a cfg(test) trait,
        // and the methods of std-trait impls.
        let found = ids(&[(
            "lib.rs",
            "pub trait Tr { fn required(&self); }\n\
             trait Hidden { fn hidden_default(&self) {} }\n\
             pub(crate) trait Crate { fn crate_default(&self) {} }\n\
             #[cfg(test)]\npub trait TestOnly { fn test_default(&self) {} }\n\
             pub struct S;\n\
             impl Clone for S { fn clone(&self) -> Self { S } }\n\
             impl Hidden for S { fn hidden_default(&self) {} }\n\
             impl Tr for S { fn required(&self) {} }\n\
             #[cfg(test)]\nimpl S { pub fn test_method(&self) {} }\n\
             #[cfg(test)]\nmod tests { pub fn helper() {} }\n\
             #[cfg(test)]\npub fn only_in_tests() {}\n\
             pub fn kept() {}\n",
        )]);
        assert_eq!(
            found,
            set(&["<pl_x::S as pl_x::Tr>::required", "pl_x::kept"])
        );
    }

    #[test]
    fn resolves_impl_paths_relative_to_the_module() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(&src, "lib.rs", "pub mod m;\npub struct Root;\n");
        write(
            &src,
            "m.rs",
            "pub mod qobject { pub struct Q; }\nimpl qobject::Q { pub fn a(&self) {} }\nimpl super::Root { pub fn b(&self) {} }\nimpl crate::Root { pub fn c(&self) {} }\npub struct G<T>(T);\nimpl<T> G<T> { pub fn d(&self) {} }\nimpl<T> self::G<T> { pub fn e(&self) {} }\n",
        );
        assert_eq!(
            public_fns("pl_x", &src.join("lib.rs")).unwrap(),
            set(&[
                "pl_x::Root::b",
                "pl_x::Root::c",
                "pl_x::m::G::d",
                "pl_x::m::G::e",
                "pl_x::m::qobject::Q::a"
            ])
        );
    }

    #[test]
    fn path_attribute_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(&src, "lib.rs", "#[path = \"elsewhere.rs\"]\nmod odd;\n");
        let err = public_fns("pl_x", &src.join("lib.rs")).unwrap_err();
        assert!(
            err.ends_with("#[path] on `mod odd` is not supported"),
            "{err}"
        );
    }

    #[test]
    fn missing_module_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(&src, "lib.rs", "mod gone;\n");
        let err = public_fns("pl_x", &src.join("lib.rs")).unwrap_err();
        assert!(err.ends_with("no file for `mod gone`"), "{err}");
    }

    #[test]
    fn counts_impls_hidden_in_const_static_and_fn_bodies() {
        let found = ids(&[(
            "lib.rs",
            "pub struct T;\n\
             const _: () = { impl T { pub fn in_const(&self) {} } };\n\
             pub static S: () = { impl T { pub fn in_static(&self) {} } };\n\
             const _: () = { const _: () = { impl T { pub fn nested_const(&self) {} } }; };\n\
             pub fn outer() -> u8 {\n\
                 impl T { pub fn in_fn_body(&self) {} }\n\
                 struct Local;\n\
                 impl Local { pub fn local_type(&self) {} }\n\
                 match 1 { _ => { impl T { pub fn in_match_arm(&self) {} } 1 } }\n\
             }\n",
        )]);
        assert_eq!(
            found,
            set(&[
                "pl_x::T::in_const",
                "pl_x::T::in_fn_body",
                "pl_x::T::in_match_arm",
                "pl_x::T::in_static",
                "pl_x::T::nested_const",
                "pl_x::outer",
            ])
        );
    }

    #[test]
    fn cfg_attr_path_on_a_module_is_an_error() {
        let err = error(&[
            (
                "lib.rs",
                "#[cfg_attr(unix, path = \"real.rs\")]\npub mod plat;\n",
            ),
            ("plat.rs", "pub fn decoy() {}\n"),
            ("real.rs", "pub fn real() {}\n"),
        ]);
        assert!(
            err.ends_with(
                "#[cfg_attr(.., path = ..)] on `mod plat` is not supported: cannot tell which file is compiled"
            ),
            "{err}"
        );
        let nested = error(&[
            (
                "lib.rs",
                "#[cfg_attr(unix, cfg_attr(test, path = \"real.rs\"))]\nmod plat;\n",
            ),
            ("plat.rs", ""),
        ]);
        assert!(
            nested.contains("on `mod plat` is not supported"),
            "{nested}"
        );
    }

    #[test]
    fn verbatim_item_is_an_error() {
        let err = error(&[("lib.rs", "pub fn declared_only();\npub fn fine() {}\n")]);
        assert!(
            err.contains("item syntax the scanner cannot read: `pub fn declared_only();`"),
            "{err}"
        );
    }

    #[test]
    fn reads_items_of_item_position_macro_invocations() {
        let found = ids(&[(
            "lib.rs",
            "macro_rules! id { ($($t:tt)*) => { $($t)* } }\n\
             id! { pub fn from_macro() {} }\n\
             id! { id! { pub fn nested() {} } }\n\
             pub struct T;\n\
             impl T { id! { pub fn method_from_macro(&self) {} } }\n\
             pub trait Tr { id! { fn default_from_macro(&self) {} } }\n",
        )]);
        assert_eq!(
            found,
            set(&[
                "pl_x::T::method_from_macro",
                "pl_x::Tr::default_from_macro",
                "pl_x::from_macro",
                "pl_x::nested",
            ])
        );
    }

    #[test]
    fn macro_invocations_without_readable_items_are_reported_with_their_file() {
        let (_dir, lib) = crate_with(&[
            (
                "lib.rs",
                "pub mod m;\ninclude!(\"generated.rs\");\nmake_fns!(a, b);\nempty!();\n",
            ),
            (
                "m.rs",
                "pub struct T;\nimpl T { methods!(x); }\npub trait Tr { defaults!(); }\n",
            ),
        ]);
        let api = scan("pl_x", &lib);
        assert!(api.errors.is_empty(), "{:?}", api.errors);
        let m = lib.with_file_name("m.rs");
        let found: Vec<(PathBuf, &str)> = api
            .opaque
            .iter()
            .map(|o| (o.file.clone(), o.mac.as_str()))
            .collect();
        assert_eq!(
            found,
            vec![
                (m.clone(), "methods"),
                (m, "defaults"),
                (lib.clone(), "include"),
                (lib.clone(), "make_fns"),
                (lib, "empty"),
            ]
        );
    }

    #[test]
    fn types_defined_by_an_unreadable_macro_still_count_their_impls() {
        let (_dir, lib) = crate_with(&[(
            "lib.rs",
            "bitflags::bitflags! { pub struct Flags: u32 { const A = 1; } }\n\
             impl Flags { pub fn extra(&self) {} }\n",
        )]);
        let api = scan("pl_x", &lib);
        assert!(api.errors.is_empty(), "{:?}", api.errors);
        assert_eq!(api.opaque.len(), 1);
        assert_eq!(
            api.ids().map(str::to_owned).collect::<BTreeSet<_>>(),
            set(&["pl_x::Flags::extra"])
        );
    }

    #[test]
    fn counts_default_methods_and_methods_of_own_trait_impls() {
        let found = ids(&[(
            "lib.rs",
            "pub mod tr { pub trait Shape { fn area(&self) -> f32; fn name(&self) -> &str { \"shape\" } } }\n\
             pub struct Sq;\n\
             impl tr::Shape for Sq { fn area(&self) -> f32 { 1.0 } }\n\
             impl tr::Shape for u8 { fn area(&self) -> f32 { 2.0 } fn name(&self) -> &str { \"u8\" } }\n\
             impl<T: Copy> crate::tr::Shape for (T, T) { fn area(&self) -> f32 { 3.0 } }\n\
             impl Default for Sq { fn default() -> Self { Sq } }\n\
             impl std::fmt::Debug for Sq { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) } }\n",
        )]);
        assert_eq!(
            found,
            set(&[
                "<(T,T) as pl_x::tr::Shape>::area",
                "<pl_x::Sq as pl_x::tr::Shape>::area",
                "<u8 as pl_x::tr::Shape>::area",
                "<u8 as pl_x::tr::Shape>::name",
                "pl_x::tr::Shape::name",
            ])
        );
    }

    #[test]
    fn counts_only_functions_reachable_from_outside_the_crate() {
        let found = ids(&[
            (
                "lib.rs",
                "mod b;\n\
                 pub use b::shown;\n\
                 pub use b::renamed_src as renamed;\n\
                 pub use b::globbed::*;\n\
                 pub mod api { pub use crate::b::Ty; pub use super::b::Alias as A; }\n\
                 mod private { pub mod deeper { pub fn unreachable() {} } }\n\
                 pub fn top() {}\n",
            ),
            (
                "b/mod.rs",
                "pub fn shown() {}\n\
                 pub fn renamed_src() {}\n\
                 pub fn hidden() {}\n\
                 pub mod globbed { pub fn g() {} fn private_g() {} }\n\
                 pub struct Ty;\nimpl Ty { pub fn m(&self) {} }\n\
                 pub struct Aliased;\npub type Alias = Aliased;\nimpl Aliased { pub fn via_alias(&self) {} }\n\
                 pub struct Never;\nimpl Never { pub fn n(&self) {} }\n\
                 pub trait Unexported { fn d(&self) {} }\n",
            ),
        ]);
        assert_eq!(
            found,
            set(&[
                "pl_x::b::Aliased::via_alias",
                "pl_x::b::Ty::m",
                "pl_x::b::globbed::g",
                "pl_x::b::renamed_src",
                "pl_x::b::shown",
                "pl_x::top",
            ])
        );
    }

    #[test]
    fn impl_self_types_and_traits_resolve_through_use_imports() {
        let found = ids(&[
            ("lib.rs", "pub mod types;\nmod imp;\nmod imp2;\n"),
            (
                "types.rs",
                "pub struct S;\npub trait Tr { fn t(&self) {} }\n",
            ),
            (
                "imp.rs",
                "use crate::types::S;\nuse crate::types::Tr as Renamed;\n\
                 impl S { pub fn from_other_file(&self) {} }\n\
                 impl Renamed for S { fn t(&self) {} }\n",
            ),
            (
                "imp2.rs",
                "use super::types::*;\nimpl S { pub fn via_glob(&self) {} }\n",
            ),
        ]);
        assert_eq!(
            found,
            set(&[
                "<pl_x::types::S as pl_x::types::Tr>::t",
                "pl_x::types::S::from_other_file",
                "pl_x::types::S::via_glob",
                "pl_x::types::Tr::t",
            ])
        );
    }

    #[test]
    fn restricted_methods_are_not_counted() {
        let found = ids(&[(
            "lib.rs",
            "pub mod m {\n\
                 pub struct T;\n\
                 impl T {\n\
                     pub fn shown(&self) {}\n\
                     pub(crate) fn c(&self) {}\n\
                     pub(super) fn s(&self) {}\n\
                     pub(in crate::m) fn i(&self) {}\n\
                     pub(self) fn p(&self) {}\n\
                     fn private(&self) {}\n\
                 }\n\
             }\n",
        )]);
        assert_eq!(found, set(&["pl_x::m::T::shown"]));
    }

    #[test]
    fn unsafe_extern_and_foreign_fns_are_counted() {
        let found = ids(&[(
            "lib.rs",
            "pub unsafe fn u() {}\n\
             pub extern \"C\" fn c() {}\n\
             pub unsafe extern \"C\" fn uc() {}\n\
             unsafe extern \"C\" { pub fn ffi_decl(); fn private_decl(); }\n",
        )]);
        assert_eq!(
            found,
            set(&["pl_x::c", "pl_x::ffi_decl", "pl_x::u", "pl_x::uc"])
        );
    }

    #[test]
    fn inherent_impl_on_an_unresolvable_type_is_an_error() {
        let err = error(&[("lib.rs", "impl Missing { pub fn x(&self) {} }\n")]);
        assert!(
            err.contains("cannot resolve the self type `Missing` of an inherent impl"),
            "{err}"
        );
    }

    #[test]
    fn inner_cfg_test_attribute_skips_a_module_file() {
        let found = ids(&[
            ("lib.rs", "pub mod t;\npub fn kept() {}\n"),
            ("t.rs", "#![cfg(test)]\npub fn only_in_tests() {}\n"),
        ]);
        assert_eq!(found, set(&["pl_x::kept"]));
    }
}
