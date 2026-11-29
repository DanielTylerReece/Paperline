// SPDX-License-Identifier: AGPL-3.0-or-later
//! Lists a crate's public functions by walking its module tree from `lib.rs`.
//!
//! Matched: free `fn` items and inherent-impl methods whose visibility is exactly `pub`, in any
//! module, at their defining path (`crate::module::fn`, `crate::module::Type::method`). Not
//! matched: `pub(crate)`/`pub(super)`/`pub(in ..)`, trait items and trait-impl methods, items
//! under `#[cfg(test)]`, and functions produced by macros. `#[path]` on a module is an error.

use std::collections::BTreeSet;
use std::path::Path;
use syn::{Attribute, ImplItem, Item, Type, Visibility};

/// Every public function path of the crate `crate_ident` whose library root is `lib_rs`.
pub fn public_fns(crate_ident: &str, lib_rs: &Path) -> Result<BTreeSet<String>, String> {
    let dir = lib_rs
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", lib_rs.display()))?;
    let mut found = BTreeSet::new();
    scan_file(lib_rs, &[crate_ident.to_owned()], dir, &mut found)?;
    Ok(found)
}

fn scan_file(
    file: &Path,
    module: &[String],
    child_dir: &Path,
    found: &mut BTreeSet<String>,
) -> Result<(), String> {
    let source =
        std::fs::read_to_string(file).map_err(|e| format!("reading {}: {e}", file.display()))?;
    let ast = syn::parse_file(&source).map_err(|e| format!("parsing {}: {e}", file.display()))?;
    scan_items(&ast.items, module, child_dir, file, found)
}

fn scan_items(
    items: &[Item],
    module: &[String],
    child_dir: &Path,
    file: &Path,
    found: &mut BTreeSet<String>,
) -> Result<(), String> {
    for item in items {
        match item {
            Item::Fn(f) if is_pub(&f.vis) && !is_cfg_test(&f.attrs) => {
                found.insert(join(module, &[f.sig.ident.to_string()]));
            }
            Item::Impl(imp) if imp.trait_.is_none() && !is_cfg_test(&imp.attrs) => {
                let self_path = self_type_path(&imp.self_ty, module, file)?;
                for impl_item in &imp.items {
                    if let ImplItem::Fn(method) = impl_item
                        && is_pub(&method.vis)
                        && !is_cfg_test(&method.attrs)
                    {
                        found.insert(join(&self_path, &[method.sig.ident.to_string()]));
                    }
                }
            }
            Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                if m.attrs.iter().any(|a| a.path().is_ident("path")) {
                    return Err(format!(
                        "{}: #[path] on `mod {}` is not supported",
                        file.display(),
                        m.ident
                    ));
                }
                let name = m.ident.to_string();
                let child_module = join_vec(module, &name);
                let grandchild_dir = child_dir.join(&name);
                match &m.content {
                    Some((_, inline_items)) => {
                        scan_items(inline_items, &child_module, &grandchild_dir, file, found)?;
                    }
                    None => {
                        let flat = child_dir.join(format!("{name}.rs"));
                        let nested = grandchild_dir.join("mod.rs");
                        let module_file = if flat.is_file() {
                            flat
                        } else if nested.is_file() {
                            nested
                        } else {
                            return Err(format!("{}: no file for `mod {name}`", file.display()));
                        };
                        scan_file(&module_file, &child_module, &grandchild_dir, found)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_pub(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test")
    })
}

/// The impl's self type as a path from the crate root, generics dropped.
fn self_type_path(ty: &Type, module: &[String], file: &Path) -> Result<Vec<String>, String> {
    let Type::Path(type_path) = ty else {
        return Err(format!(
            "{}: inherent impl on a non-path type",
            file.display()
        ));
    };
    let mut path: Vec<String> = module.to_vec();
    for (i, segment) in type_path.path.segments.iter().enumerate() {
        let ident = segment.ident.to_string();
        match ident.as_str() {
            "crate" if i == 0 => path.truncate(1),
            "self" if i == 0 => {}
            "super" => {
                if path.len() <= 1 {
                    return Err(format!("{}: `super` above the crate root", file.display()));
                }
                path.pop();
            }
            _ => path.push(ident),
        }
    }
    Ok(path)
}

fn join(prefix: &[String], rest: &[String]) -> String {
    prefix
        .iter()
        .chain(rest)
        .cloned()
        .collect::<Vec<_>>()
        .join("::")
}

fn join_vec(prefix: &[String], name: &str) -> Vec<String> {
    let mut v = prefix.to_vec();
    v.push(name.to_owned());
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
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
        assert_eq!(
            found,
            set(&[
                "pl_x::a::T::m",
                "pl_x::a::deep::c",
                "pl_x::a::deep::later",
                "pl_x::b::in_private_module",
                "pl_x::b::inline::x",
                "pl_x::top",
            ])
        );
    }

    #[test]
    fn skips_cfg_test_items_and_trait_items() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(
            &src,
            "lib.rs",
            "pub trait Tr { fn t(&self); }\n#[cfg(test)]\nmod tests { pub fn helper() {} }\n#[cfg(test)]\npub fn only_in_tests() {}\npub fn kept() {}\n",
        );
        assert_eq!(
            public_fns("pl_x", &src.join("lib.rs")).unwrap(),
            set(&["pl_x::kept"])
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
            "pub mod qobject { pub struct Q; }\nimpl qobject::Q { pub fn a(&self) {} }\nimpl super::Root { pub fn b(&self) {} }\nimpl crate::Root { pub fn c(&self) {} }\npub struct G<T>(T);\nimpl<T> G<T> { pub fn d(&self) {} }\n",
        );
        assert_eq!(
            public_fns("pl_x", &src.join("lib.rs")).unwrap(),
            set(&[
                "pl_x::Root::b",
                "pl_x::Root::c",
                "pl_x::m::G::d",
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
}
