// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reachability from outside the crate, and the counted functions it yields.

use super::*;

impl CrateApi {
    /// Definitions reachable from outside the crate through `pub` names.
    pub(super) fn reachable(&self) -> HashSet<DefId> {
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

    pub(super) fn build_entries(&mut self, methods: Vec<(String, Owner, String)>) {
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
