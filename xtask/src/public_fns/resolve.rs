// SPDX-License-Identifier: AGPL-3.0-or-later
//! Name resolution: scopes, `use` imports and globs, visibility, impl self types and traits.

use super::*;

impl CrateApi {
    pub(super) fn module_of(&self, mut scope: ScopeId) -> ScopeId {
        while let ScopeKind::Block { parent } = self.scopes[scope].kind {
            scope = parent;
        }
        scope
    }

    pub(super) fn parent_module(&self, module: ScopeId) -> Option<ScopeId> {
        match self.scopes[module].kind {
            ScopeKind::Module { parent, .. } => parent,
            ScopeKind::Block { parent } => Some(self.module_of(parent)),
        }
    }

    pub(super) fn module_def(&self, module: ScopeId) -> DefId {
        match self.scopes[module].kind {
            ScopeKind::Module { def, .. } => def,
            ScopeKind::Block { .. } => unreachable!("blocks have no definition"),
        }
    }

    /// True when a binding with visibility `vis` can be named from module `from`.
    pub(super) fn visible(&self, vis: Vis, from: ScopeId) -> bool {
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

    pub(super) fn vis_min(&self, a: Vis, b: Vis) -> Vis {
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
    pub(super) fn lookup(&self, module: ScopeId, name: &str) -> Vec<DefId> {
        let found = self.bindings(module, name, &mut Seen::new());
        found.defs.into_iter().map(|(d, _)| d).collect()
    }

    /// The bindings of `name` in `scope`: its own items and `use` imports, else what its glob
    /// imports bring in (only names visible to the importing module).
    pub(super) fn bindings(&self, scope: ScopeId, name: &str, seen: &mut Seen) -> Found {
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
    pub(super) fn resolve_in(&self, scope: ScopeId, path: &UsePath, seen: &mut Seen) -> Res {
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
    pub(super) fn as_type(&self, def: DefId) -> Option<DefId> {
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

    pub(super) fn def_path(&self, def: DefId) -> Option<String> {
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
    pub(super) fn phantom(&mut self, module: ScopeId, name: &str) -> DefId {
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
    pub(super) fn resolve_impls(&mut self) -> Vec<(String, Owner, String)> {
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

    pub(super) fn inherent_self(&mut self, i: usize) -> Result<DefId, String> {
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
    pub(super) fn own_trait(&mut self, i: usize, trait_path: &syn::Path) -> Option<DefId> {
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
    pub(super) fn local_self_type(&self, rec: &ImplRec) -> Option<DefId> {
        let path = type_path(&rec.self_ty)?;
        if path.segs.len() == 1 && rec.generics.contains(&path.segs[0]) {
            return None;
        }
        match self.resolve_in(rec.scope, &path, &mut Seen::new()) {
            Res::Defs(defs) => defs.into_iter().find_map(|d| self.as_type(d)),
            _ => None,
        }
    }
}
