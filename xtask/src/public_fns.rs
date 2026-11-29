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
//! items of macro invocations whose tokens parse as items, at item position (`syn::File`, or impl,
//! trait and `extern` items inside those) and at statement position in blocks.
//!
//! Not counted: `pub(crate)`/`pub(super)`/`pub(in ..)`/private items, anything under `#[cfg(test)]`,
//! `pub` items of private modules that are never re-exported, impls of std or other external
//! traits, and required trait methods without a body.
//!
//! Errors (the gate exits 2): `#[path]` or a `cfg_attr` that may set one on a module, a missing or
//! unparsable module file, item syntax `syn` keeps as `Verbatim` (items, impl, trait and `extern`
//! items), an inherent impl whose self type cannot be resolved, and, reported to the caller as
//! [`OpaqueMacro`] (exit 2 unless exempted), the invocations whose output the scanner cannot see
//! ([`macros`]): an item-position invocation whose tokens are not items (`include!`, empty
//! invocations), any invocation of a crate `macro_rules!` that can emit `fn` or `impl`, and
//! attribute macros. The contents of an item under an attribute macro are not read; its own name
//! (a function, type, trait or module) still is.
//!
//! Residuals a source scanner cannot close (threat model: accidental omissions):
//! - Derive macros are not expanded (they implement traits; external-trait impls are not counted).
//! - A macro from another crate is read as if it expanded to its input: at item position when its
//!   tokens parse as items, and in blocks only then (otherwise it is taken for an expression macro
//!   such as `assert!`).
//! - A crate `macro_rules!` that emits `pub use` or `mod` items but no `fn`/`impl` is transparent.
//! - `cfg` predicates other than `test` are not evaluated (such items are counted).
//! - A `pub` type in a private module that a public function returns is reachable but unnameable;
//!   its methods are not counted here. The workspace lint `unnameable_types = "deny"` rejects such
//!   types, and the gate requires every library crate to inherit the workspace lints (a local
//!   `#[allow(unnameable_types)]` remains possible).

use proc_macro2::{Delimiter, Spacing, Span, TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use syn::parse::{Parse, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{
    Attribute, ForeignItem, ImplItem, Item, Stmt, Token, TraitItem, Type, UseTree, Visibility,
};

mod macros;
mod reach;
mod resolve;
mod scan;

type ScopeId = usize;
type DefId = usize;

/// The crate root's module scope and its definition.
const ROOT: usize = 0;

/// A macro invocation whose output the scanner cannot see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaqueMacro {
    /// The file holding the invocation.
    pub file: PathBuf,
    /// The macro path as written, whitespace removed (`include`, `bitflags::bitflags`).
    pub mac: String,
    /// Which invocation of `mac` in `file` this is, counting from 1 in reading order.
    pub ordinal: usize,
    /// What kind of invocation hides the output.
    pub kind: OpaqueKind,
}

/// Why an invocation is opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpaqueKind {
    /// A function-like macro (`mac!`).
    Macro,
    /// An attribute macro (`#[mac]`).
    Attribute,
    /// A derive that is not known to implement traits only (`#[derive(new)]`).
    Derive,
    /// A lint attribute that would let `unnameable_types` through (`#[allow(unnameable_types)]`).
    Lint,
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
    macros: HashMap<String, Vec<macros::MacroRules>>,
    invocations: Vec<macros::Invocation>,
    invocation_counts: HashMap<(PathBuf, String), usize>,
    /// Problems that make the gate fail with exit code 2.
    pub errors: Vec<String>,
    /// Macro invocations whose output cannot be seen, in reading order.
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
        macros: HashMap::new(),
        invocations: Vec::new(),
        invocation_counts: HashMap::new(),
        errors: Vec::new(),
        opaque: Vec::new(),
    };
    let dir = lib_rs.parent().unwrap_or(Path::new("."));
    api.scan_file(lib_rs, ROOT, dir);
    api.settle_macros();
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

    /// (file, macro, invocation number, attribute macro) of every opaque invocation.
    fn opaque(api: &CrateApi) -> Vec<(PathBuf, &str, usize, OpaqueKind)> {
        api.opaque
            .iter()
            .map(|o| (o.file.clone(), o.mac.as_str(), o.ordinal, o.kind))
            .collect()
    }

    #[test]
    fn macro_invocations_without_readable_items_are_reported_with_their_file() {
        let (_dir, lib) = crate_with(&[
            (
                "lib.rs",
                "pub mod m;\ninclude!(\"generated.rs\");\nmake_fns!(a, b);\nempty!();\ninclude!(\"more.rs\");\n",
            ),
            (
                "m.rs",
                "pub struct T;\nimpl T { methods!(x); }\npub trait Tr { defaults!(); }\n",
            ),
        ]);
        let api = scan("pl_x", &lib);
        assert!(api.errors.is_empty(), "{:?}", api.errors);
        let m = lib.with_file_name("m.rs");
        assert_eq!(
            opaque(&api),
            vec![
                (m.clone(), "methods", 1, OpaqueKind::Macro),
                (m, "defaults", 1, OpaqueKind::Macro),
                (lib.clone(), "include", 1, OpaqueKind::Macro),
                (lib.clone(), "make_fns", 1, OpaqueKind::Macro),
                (lib.clone(), "empty", 1, OpaqueKind::Macro),
                (lib, "include", 2, OpaqueKind::Macro),
            ]
        );
    }

    #[test]
    fn reads_items_of_statement_position_macros_in_blocks() {
        let found = ids(&[(
            "lib.rs",
            "macro_rules! id { ($($t:tt)*) => { $($t)* } }\n\
             pub struct T;\n\
             const _: () = { id! { impl T { pub fn id_in_block(&self) {} } } };\n\
             pub fn f() { id!(impl T { pub fn in_fn_body(&self) {} }); assert!(true); }\n",
        )]);
        assert_eq!(
            found,
            set(&["pl_x::T::id_in_block", "pl_x::T::in_fn_body", "pl_x::f"])
        );
    }

    #[test]
    fn crate_macros_that_can_emit_fns_or_impls_are_opaque_wherever_invoked() {
        let (_dir, lib) = crate_with(&[(
            "lib.rs",
            "crate::late! { pub struct Early; }\n\
             macro_rules! id { ($($t:tt)*) => { $($t)* } }\n\
             macro_rules! mk { ($t:ident) => { impl $t { pub fn gen_in_block(&self) {} } } }\n\
             macro_rules! sneaky { ($($t:tt)*) => { pub fn hidden_sneaky() {} } }\n\
             macro_rules! wrap { ($e:expr) => { $crate::mk!(T) } }\n\
             macro_rules! only_exprs { ($e:expr) => { $e + 1 } }\n\
             pub struct T;\n\
             const _: () = { mk!(T); };\n\
             const _: () = { mk!(T); };\n\
             sneaky! { pub struct Decoy; }\n\
             pub fn f() -> u8 { let _x = wrap!(1); only_exprs!(1) }\n\
             id! { pub fn transparent() {} }\n\
             #[macro_export]\n\
             macro_rules! late { ($($t:tt)*) => { $($t)* pub fn extra() {} } }\n",
        )]);
        let api = scan("pl_x", &lib);
        assert!(api.errors.is_empty(), "{:?}", api.errors);
        assert_eq!(
            opaque(&api),
            vec![
                (lib.clone(), "crate::late", 1, OpaqueKind::Macro),
                (lib.clone(), "mk", 1, OpaqueKind::Macro),
                (lib.clone(), "mk", 2, OpaqueKind::Macro),
                (lib.clone(), "sneaky", 1, OpaqueKind::Macro),
                (lib, "wrap", 1, OpaqueKind::Macro),
            ]
        );
        assert_eq!(
            api.ids().map(str::to_owned).collect::<BTreeSet<_>>(),
            set(&["pl_x::f", "pl_x::transparent"])
        );
    }

    #[test]
    fn attribute_macros_are_opaque_but_builtin_tool_and_derive_helper_attributes_are_not() {
        let (_dir, lib) = crate_with(&[(
            "lib.rs",
            "#[derive(Debug, Clone, serde::Serialize)]\n#[serde(rename_all = \"camelCase\")]\npub struct D;\n\
             #[tracing::instrument]\npub fn traced() {}\n\
             #[cfg_attr(unix, my_attr)]\npub fn cfgd() {}\n\
             #[inline]\n#[must_use]\n#[doc(hidden)]\n#[allow(dead_code)]\n#[rustfmt::skip]\n#[unsafe(no_mangle)]\n\
             pub fn plain() -> u8 { 1 }\n\
             #[cxx_qt::bridge]\npub mod bridge {\n\
                 unsafe extern \"C++\" { include!(\"x.h\"); type Q = super::Q; }\n\
                 pub fn inside() {}\n\
             }\n\
             impl bridge::Q { pub fn on_hidden_type(&self) {} }\n\
             pub struct W;\n\
             impl W { #[my_attr] pub fn marked(&self) {} }\n",
        )]);
        let api = scan("pl_x", &lib);
        assert!(api.errors.is_empty(), "{:?}", api.errors);
        assert_eq!(
            opaque(&api),
            vec![
                (lib.clone(), "tracing::instrument", 1, OpaqueKind::Attribute),
                (lib.clone(), "my_attr", 1, OpaqueKind::Attribute),
                (lib.clone(), "cxx_qt::bridge", 1, OpaqueKind::Attribute),
                (lib, "my_attr", 2, OpaqueKind::Attribute),
            ]
        );
        assert_eq!(
            api.ids().map(str::to_owned).collect::<BTreeSet<_>>(),
            set(&[
                "pl_x::W::marked",
                "pl_x::bridge::Q::on_hidden_type",
                "pl_x::cfgd",
                "pl_x::plain",
                "pl_x::traced",
            ])
        );
    }

    #[test]
    fn derives_other_than_trait_only_ones_are_opaque_and_helpers_need_their_derive() {
        let (_dir, lib) = crate_with(&[(
            "lib.rs",
            "#[derive(new)]\npub struct R1;\n\
             #[derive(Debug)]\n#[bitfield]\npub struct R2;\n\
             #[derive(Debug)]\n#[serde(rename = \"x\")]\npub struct NoSerdeDerive;\n\
             #[cfg_attr(feature = \"serde\", derive(Serialize))]\n\
             #[cfg_attr(feature = \"serde\", serde(rename_all = \"camelCase\"))]\npub struct Q1;\n\
             #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]\n\
             #[derive(std::fmt::Debug, core::hash::Hash, serde::Deserialize)]\npub struct TraitOnly;\n\
             #[derive(thiserror::Error, Debug)]\n#[error(\"failed\")]\npub struct Failure;\n\
             #[derive(Debug, derive_more::Display, getset::Getters)]\npub struct Two;\n",
        )]);
        let api = scan("pl_x", &lib);
        assert!(api.errors.is_empty(), "{:?}", api.errors);
        assert_eq!(
            opaque(&api),
            vec![
                (lib.clone(), "derive(new)", 1, OpaqueKind::Derive),
                (lib.clone(), "bitfield", 1, OpaqueKind::Attribute),
                (lib.clone(), "serde", 1, OpaqueKind::Attribute),
                (
                    lib.clone(),
                    "derive(derive_more::Display)",
                    1,
                    OpaqueKind::Derive
                ),
                (lib, "derive(getset::Getters)", 1, OpaqueKind::Derive),
            ]
        );
    }

    #[test]
    fn lint_attributes_letting_unnameable_types_through_are_opaque() {
        let (_dir, lib) = crate_with(&[
            (
                "lib.rs",
                "#![allow(unnameable_types)]\n\
                 pub mod m;\n\
                 mod imp { #[allow(unnameable_types)] pub struct Hidden; impl Hidden { pub fn method(&self) {} } }\n\
                 pub fn a() -> imp::Hidden { imp::Hidden }\n\
                 mod n { #![warn(unnameable_types)] }\n\
                 #[cfg_attr(unix, allow(dead_code, unnameable_types))]\npub struct Z;\n\
                 #[allow(dead_code, warnings)]\npub struct NotThisOne;\n\
                 pub mod r;\n",
            ),
            ("m.rs", "#![expect(unnameable_types)]\npub fn in_m() {}\n"),
            (
                "r.rs",
                "#![allow(unnameable_types, reason = \"x\")]\n\
                 #[allow(unnameable_types, reason = \"cxx-qt generated\")]\npub struct A;\n\
                 #[expect(unnameable_types, reason = \"x\")]\npub struct B;\n\
                 #[cfg_attr(unix, allow(dead_code, unnameable_types, reason = \"x\"))]\npub struct C;\n\
                 #[allow(dead_code, reason = \"not this lint\")]\npub struct D;\n\
                 #[warn(dead_code, \"unparsable\")]\npub struct E;\n",
            ),
        ]);
        let api = scan("pl_x", &lib);
        assert!(api.errors.is_empty(), "{:?}", api.errors);
        let m = lib.with_file_name("m.rs");
        let r = lib.with_file_name("r.rs");
        assert_eq!(
            opaque(&api),
            vec![
                (lib.clone(), "allow(unnameable_types)", 1, OpaqueKind::Lint),
                (m, "expect(unnameable_types)", 1, OpaqueKind::Lint),
                (lib.clone(), "allow(unnameable_types)", 2, OpaqueKind::Lint),
                (lib.clone(), "warn(unnameable_types)", 1, OpaqueKind::Lint),
                (lib.clone(), "allow(unnameable_types)", 3, OpaqueKind::Lint),
                (r.clone(), "allow(unnameable_types)", 1, OpaqueKind::Lint),
                (r.clone(), "allow(unnameable_types)", 2, OpaqueKind::Lint),
                (r.clone(), "expect(unnameable_types)", 1, OpaqueKind::Lint),
                (r.clone(), "allow(unnameable_types)", 3, OpaqueKind::Lint),
                // A lint list that does not parse is taken to name the lint (fail closed).
                (r, "warn(unnameable_types)", 1, OpaqueKind::Lint),
            ]
        );
        assert_eq!(
            api.ids().map(str::to_owned).collect::<BTreeSet<_>>(),
            set(&["pl_x::a", "pl_x::m::in_m"])
        );
    }

    #[test]
    fn crate_macros_that_can_emit_modules_are_opaque() {
        let (_dir, lib) = crate_with(&[(
            "lib.rs",
            "macro_rules! mods { ($($t:tt)*) => { $($t)* pub mod extra {} } }\nmods! { pub struct Decoy; }\n",
        )]);
        let api = scan("pl_x", &lib);
        assert_eq!(opaque(&api), vec![(lib, "mods", 1, OpaqueKind::Macro)]);
    }

    #[test]
    fn foreign_item_macros_are_read_and_foreign_verbatim_is_an_error() {
        let found = ids(&[(
            "lib.rs",
            "macro_rules! id { ($($t:tt)*) => { $($t)* } }\n\
             unsafe extern \"C\" { id! { pub fn from_foreign_macro(); } }\n",
        )]);
        assert_eq!(found, set(&["pl_x::from_foreign_macro"]));
        let err = error(&[("lib.rs", "unsafe extern \"C\" { type Opaque = u8; }\n")]);
        assert!(
            err.contains("item syntax the scanner cannot read: `type Opaque=u8;`"),
            "{err}"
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
