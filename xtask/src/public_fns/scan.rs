// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reading sources: files, items, blocks and macro invocations into scopes and definitions.

use super::macros::{attribute_findings, macro_name};
use super::*;

impl CrateApi {
    pub(super) fn scan_file(&mut self, file: &Path, module: ScopeId, child_dir: &Path) {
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
        // Inner attributes of the file (`#![allow(unnameable_types)]`).
        self.attribute_macros(&ast.attrs, module, &ctx);
        for item in &ast.items {
            self.item(item, module, &ctx);
        }
    }

    pub(super) fn item(&mut self, item: &Item, scope: ScopeId, ctx: &Ctx) {
        let attrs = item_attrs(item);
        if is_cfg_test(attrs) {
            return;
        }
        if self.attribute_macros(attrs, scope, ctx) {
            return self.declare(item, scope, ctx);
        }
        match item {
            Item::Fn(f) => {
                self.bind_def(scope, &f.vis, &f.sig.ident, Kind::Fn);
                self.block(&f.block.stmts, scope, ctx);
            }
            Item::ForeignMod(foreign) => self.foreign_items(&foreign.items, scope, ctx),
            Item::Struct(_) | Item::Enum(_) | Item::Union(_) | Item::Type(_) => {
                self.declare(item, scope, ctx);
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
                self.record_impl(imp, methods, scope, ctx);
            }
            Item::Mod(m) => self.module(m, scope, ctx),
            Item::Use(_) | Item::ExternCrate(_) => self.declare(item, scope, ctx),
            Item::Macro(m) if m.ident.is_some() => {
                if m.mac.path.is_ident("macro_rules")
                    && let Some(name) = &m.ident
                {
                    self.define_macro(&name.to_string(), &m.mac.tokens);
                }
            }
            Item::Macro(m) => {
                if matches!(self.scopes[scope].kind, ScopeKind::Module { .. }) {
                    self.item_macro(&m.mac, scope, ctx);
                } else {
                    self.statement_macro(&m.mac, scope, ctx);
                }
            }
            Item::Verbatim(tokens) => self.unreadable(tokens, ctx),
            Item::Const(_) | Item::Static(_) | Item::TraitAlias(_) => {
                self.tokens(item.to_token_stream(), scope, ctx);
            }
            other => self.unreadable(&other.to_token_stream(), ctx),
        }
    }

    /// Binds an item's name without reading what is inside it: for items under an attribute
    /// macro (their expansion is unknown) and for the plain declarations shared with `item`.
    fn declare(&mut self, item: &Item, scope: ScopeId, ctx: &Ctx) {
        match item {
            Item::Fn(f) => self.bind_def(scope, &f.vis, &f.sig.ident, Kind::Fn),
            Item::Struct(s) => self.bind_def(scope, &s.vis, &s.ident, Kind::Type),
            Item::Enum(e) => self.bind_def(scope, &e.vis, &e.ident, Kind::Type),
            Item::Union(u) => self.bind_def(scope, &u.vis, &u.ident, Kind::Type),
            Item::Type(t) => {
                self.bind_def(scope, &t.vis, &t.ident, Kind::Alias(type_path(&t.ty)));
            }
            Item::Trait(t) => {
                let defaults = t
                    .items
                    .iter()
                    .filter_map(|i| match i {
                        TraitItem::Fn(f) if f.default.is_some() && !is_cfg_test(&f.attrs) => {
                            Some(f.sig.ident.to_string())
                        }
                        _ => None,
                    })
                    .collect();
                self.bind_def(scope, &t.vis, &t.ident, Kind::Trait(defaults));
            }
            Item::Impl(imp) => {
                let methods = imp
                    .items
                    .iter()
                    .filter_map(|i| match i {
                        ImplItem::Fn(f) if !is_cfg_test(&f.attrs) => {
                            Some((f.sig.ident.to_string(), is_pub(&f.vis)))
                        }
                        _ => None,
                    })
                    .collect();
                self.record_impl(imp, methods, scope, ctx);
            }
            Item::Mod(m) => {
                // An attribute macro rewrites the whole module: name it, read nothing inside,
                // and let names the scanner cannot find in it resolve as macro-made types.
                let child = self.new_module(m, scope);
                self.scopes[child].opaque = true;
            }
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
            _ => {}
        }
    }

    fn record_impl(
        &mut self,
        imp: &syn::ItemImpl,
        methods: Vec<(String, bool)>,
        scope: ScopeId,
        ctx: &Ctx,
    ) {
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

    /// Records the attribute macros, non-trait-only derives and `unnameable_types` allowances on
    /// an item as opaque invocations; true when an attribute macro rewrites the item (derives and
    /// lint attributes leave the item itself readable).
    fn attribute_macros(&mut self, attrs: &[Attribute], scope: ScopeId, ctx: &Ctx) -> bool {
        let mut rewritten = false;
        for finding in attribute_findings(attrs) {
            rewritten |= finding.kind == OpaqueKind::Attribute;
            let name = finding.key.clone();
            let index = self.record(finding.key, name, finding.kind, ctx, scope);
            self.make_opaque(index);
        }
        rewritten
    }

    /// An item-position invocation in a module: read the items its tokens parse as, else it is
    /// opaque.
    fn item_macro(&mut self, mac: &syn::Macro, scope: ScopeId, ctx: &Ctx) {
        let index = self.invocation(&mac.path, ctx, scope);
        if self.emits(&macro_name(&mac.path)) {
            return self.make_opaque(index);
        }
        match parse_items::<File>(&mac.tokens) {
            Some(file) => {
                for inner in &file.0.items {
                    self.item(inner, scope, ctx);
                }
            }
            None => self.make_opaque(index),
        }
    }

    /// A statement-position invocation in a block: read the items its tokens parse as; tokens
    /// that are not items belong to an expression macro (`assert!`, `write!`) and define nothing.
    fn statement_macro(&mut self, mac: &syn::Macro, scope: ScopeId, ctx: &Ctx) {
        let index = self.invocation(&mac.path, ctx, scope);
        if self.emits(&macro_name(&mac.path)) {
            return self.make_opaque(index);
        }
        if let Some(file) = parse_items::<File>(&mac.tokens) {
            for inner in &file.0.items {
                self.item(inner, scope, ctx);
            }
        }
    }

    pub(super) fn trait_items(
        &mut self,
        items: &[TraitItem],
        defaults: &mut Vec<String>,
        scope: ScopeId,
        ctx: &Ctx,
    ) {
        for item in items {
            match item {
                TraitItem::Fn(f) => {
                    if is_cfg_test(&f.attrs) {
                        continue;
                    }
                    let opaque = self.attribute_macros(&f.attrs, scope, ctx);
                    if let Some(body) = &f.default {
                        defaults.push(f.sig.ident.to_string());
                        if !opaque {
                            self.block(&body.stmts, scope, ctx);
                        }
                    }
                }
                TraitItem::Macro(m) => {
                    if is_cfg_test(&m.attrs) {
                        continue;
                    }
                    let index = self.invocation(&m.mac.path, ctx, scope);
                    match parse_items::<Many<TraitItem>>(&m.mac.tokens) {
                        Some(inner) if !self.emits(&macro_name(&m.mac.path)) => {
                            self.trait_items(&inner.0, defaults, scope, ctx);
                        }
                        _ => self.make_opaque(index),
                    }
                }
                TraitItem::Const(c) => {
                    if !is_cfg_test(&c.attrs) && !self.attribute_macros(&c.attrs, scope, ctx) {
                        self.tokens(item.to_token_stream(), scope, ctx);
                    }
                }
                TraitItem::Type(t) => {
                    if !is_cfg_test(&t.attrs) && !self.attribute_macros(&t.attrs, scope, ctx) {
                        self.tokens(item.to_token_stream(), scope, ctx);
                    }
                }
                TraitItem::Verbatim(tokens) => self.unreadable(tokens, ctx),
                other => self.unreadable(&other.to_token_stream(), ctx),
            }
        }
    }

    pub(super) fn impl_items(
        &mut self,
        items: &[ImplItem],
        methods: &mut Vec<(String, bool)>,
        scope: ScopeId,
        ctx: &Ctx,
    ) {
        for item in items {
            match item {
                ImplItem::Fn(f) => {
                    if is_cfg_test(&f.attrs) {
                        continue;
                    }
                    methods.push((f.sig.ident.to_string(), is_pub(&f.vis)));
                    if !self.attribute_macros(&f.attrs, scope, ctx) {
                        self.block(&f.block.stmts, scope, ctx);
                    }
                }
                ImplItem::Macro(m) => {
                    if is_cfg_test(&m.attrs) {
                        continue;
                    }
                    let index = self.invocation(&m.mac.path, ctx, scope);
                    match parse_items::<Many<ImplItem>>(&m.mac.tokens) {
                        Some(inner) if !self.emits(&macro_name(&m.mac.path)) => {
                            self.impl_items(&inner.0, methods, scope, ctx);
                        }
                        _ => self.make_opaque(index),
                    }
                }
                ImplItem::Const(c) => {
                    if !is_cfg_test(&c.attrs) && !self.attribute_macros(&c.attrs, scope, ctx) {
                        self.tokens(item.to_token_stream(), scope, ctx);
                    }
                }
                ImplItem::Type(t) => {
                    if !is_cfg_test(&t.attrs) && !self.attribute_macros(&t.attrs, scope, ctx) {
                        self.tokens(item.to_token_stream(), scope, ctx);
                    }
                }
                ImplItem::Verbatim(tokens) => self.unreadable(tokens, ctx),
                other => self.unreadable(&other.to_token_stream(), ctx),
            }
        }
    }

    fn foreign_items(&mut self, items: &[ForeignItem], scope: ScopeId, ctx: &Ctx) {
        for item in items {
            match item {
                ForeignItem::Fn(f) => {
                    if !is_cfg_test(&f.attrs) {
                        self.attribute_macros(&f.attrs, scope, ctx);
                        self.bind_def(scope, &f.vis, &f.sig.ident, Kind::Fn);
                    }
                }
                ForeignItem::Static(s) => {
                    if !is_cfg_test(&s.attrs) {
                        self.attribute_macros(&s.attrs, scope, ctx);
                    }
                }
                ForeignItem::Type(t) => {
                    if !is_cfg_test(&t.attrs) {
                        self.attribute_macros(&t.attrs, scope, ctx);
                    }
                }
                ForeignItem::Macro(m) => {
                    if is_cfg_test(&m.attrs) {
                        continue;
                    }
                    let index = self.invocation(&m.mac.path, ctx, scope);
                    match parse_items::<Many<ForeignItem>>(&m.mac.tokens) {
                        Some(inner) if !self.emits(&macro_name(&m.mac.path)) => {
                            self.foreign_items(&inner.0, scope, ctx);
                        }
                        _ => self.make_opaque(index),
                    }
                }
                ForeignItem::Verbatim(tokens) => self.unreadable(tokens, ctx),
                other => self.unreadable(&other.to_token_stream(), ctx),
            }
        }
    }

    /// Creates the scope of module `m` declared in `scope` and binds its name.
    fn new_module(&mut self, m: &syn::ItemMod, scope: ScopeId) -> ScopeId {
        let path = match &self.scopes[scope].kind {
            ScopeKind::Module {
                path: Some(path), ..
            } => Some(with(path, &m.ident.to_string())),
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
        child
    }

    pub(super) fn module(&mut self, m: &syn::ItemMod, scope: ScopeId, ctx: &Ctx) {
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
        let child = self.new_module(m, scope);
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
    pub(super) fn block(&mut self, stmts: &[Stmt], parent: ScopeId, ctx: &Ctx) {
        let scope = self.scopes.len();
        self.scopes.push(Scope {
            kind: ScopeKind::Block { parent },
            bindings: Vec::new(),
            opaque: false,
        });
        for stmt in stmts {
            match stmt {
                Stmt::Item(item) => self.item(item, scope, ctx),
                Stmt::Macro(m) => {
                    if !is_cfg_test(&m.attrs) {
                        self.statement_macro(&m.mac, scope, ctx);
                    }
                }
                Stmt::Expr(syn::Expr::Macro(m), _) => {
                    if !is_cfg_test(&m.attrs) {
                        self.statement_macro(&m.mac, scope, ctx);
                    }
                }
                other => self.tokens(other.to_token_stream(), scope, ctx),
            }
        }
    }

    /// Finds blocks inside arbitrary tokens (expressions, types, field lists) and reads their
    /// items. Macro invocations are recorded (a crate macro that can emit functions is opaque)
    /// but their arguments are not read.
    pub(super) fn tokens(&mut self, tokens: TokenStream, scope: ScopeId, ctx: &Ctx) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        for (i, tree) in trees.iter().enumerate() {
            let TokenTree::Group(group) = tree else {
                continue;
            };
            let macro_args = i >= 2
                && matches!(&trees[i - 1], TokenTree::Punct(p) if p.as_char() == '!')
                && matches!(&trees[i - 2], TokenTree::Ident(id) if !is_keyword(&id.to_string()));
            if macro_args {
                let path = macro_path_before(&trees, i - 1);
                let index = self.invocation(&path, ctx, scope);
                if self.emits(&macro_name(&path)) {
                    self.make_opaque(index);
                }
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

    pub(super) fn unreadable(&mut self, tokens: &TokenStream, ctx: &Ctx) {
        self.errors.push(format!(
            "{}: item syntax the scanner cannot read: `{}`",
            ctx.file.display(),
            tidy(&tokens.to_string())
        ));
    }

    pub(super) fn bind_def(
        &mut self,
        scope: ScopeId,
        vis: &Visibility,
        ident: &syn::Ident,
        kind: Kind,
    ) {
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

    pub(super) fn bind_use(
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

    pub(super) fn vis(&self, vis: &Visibility, scope: ScopeId) -> Vis {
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
}

/// The macro path written before the `!` at `bang` (`a::b!` → `a::b`).
fn macro_path_before(trees: &[TokenTree], bang: usize) -> syn::Path {
    let mut start = bang;
    while start >= 1 && matches!(&trees[start - 1], TokenTree::Ident(_)) {
        start -= 1;
        let colons = start >= 2
            && matches!(&trees[start - 1], TokenTree::Punct(p) if p.as_char() == ':')
            && matches!(&trees[start - 2], TokenTree::Punct(p) if p.as_char() == ':' && p.spacing() == Spacing::Joint);
        if !colons {
            break;
        }
        start -= 2;
    }
    let tokens: TokenStream = trees[start..bang].iter().cloned().collect();
    syn::parse2(tokens)
        .unwrap_or_else(|_| syn::Path::from(syn::Ident::new("unknown", Span::call_site())))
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
