// SPDX-License-Identifier: AGPL-3.0-or-later
//! The C++ half of `cargo xtask bench-coverage` (spec §16.1, §16.2; Task E17): every counted member
//! of the C++ classes in `app/src/*.h` and `crates/pl_bridge/include/paperline/*.h` needs a
//! `QBENCHMARK` slot in its bench file or an exemption.
//!
//! Matching rules:
//! - Classes: the classes and structs a token scan finds defined in those headers (`class|struct
//!   <Name>` followed by `:`, `{` or `final`, with any attributes, macros and calls such as
//!   `EXPORT_MACRO` or `alignas(16)` before the name; forward declarations, elaborated types,
//!   template parameters, `enum class` and `friend class` are not definitions; an `extern "C"`
//!   block is namespace scope), qualified with their namespaces and enclosing classes as clang
//!   prints them (`paperline::SingleInstance`, `CanvasInput::TextPos`); templates are named as
//!   written, without their parameters. A nested class declared in a private or protected section
//!   is no public API and is skipped. The scan fails closed: the definition of a template
//!   specialization or of a qualified name (`class Foo<int> {`, `class Outer::Inner {`) is an
//!   error, and so is a class clang does not define (code under `#if 0`). One exception (G74):
//!   the tokens of `class lower_export Name {` and of `struct timespec when{};` (a variable or
//!   data member of an elaborated type with a brace initialiser) have the same shape, so a name
//!   with a plain identifier before it that clang defines no class of, but declares as a
//!   variable or data member, is no class. `struct timespec now() const {` (a function) is no
//!   definition either.
//! - Counted members, read from clang's JSON AST of each class: public member functions
//!   (constructors included; destructors, operators, conversion functions, deleted, defaulted and
//!   implicit members excluded), public slots, and `Q_INVOKABLE` members of any access; one per
//!   name (overloads count once). Not counted: signals (members after `Q_SIGNALS`, or marked
//!   `Q_SIGNAL`), inherited constructors (`using Base::Base`), the members `Q_OBJECT` and
//!   `Q_GADGET` declare (`metaObject`, `qt_metacast`, `qt_metacall`, `qt_static_metacall`, `tr`,
//!   `trUtf8`, `qt_check_for_QGADGET_macro`), and any member a macro from a header outside the
//!   repository declares (Qt's `QML_*` markers too; [`from_outside_macro`]).
//! - Bench file: a class declared in `<dir>/<name>.h` is benchmarked in
//!   `tests/cpp/tst_<name>_bench.cpp`.
//! - A private slot (after `private slots:` or `private Q_SLOTS:`) covers `Class::method` when its
//!   body contains `QBENCHMARK` or `QBENCHMARK_ONCE`, its name, after an optional `bench_` prefix
//!   (the prefix most phase-E bench files use), is `method`, `method_<suffix>`, `Class_method` or
//!   `Class_method_<suffix>` (`Class` unqualified; `method` also in snake case, `open_document`
//!   for `openDocument`, as tst_windows_bench names its slots; a constructor's slot uses
//!   `construct` or `constructor` for `method`), and its body calls the method (`method(`) or, for a
//!   constructor, constructs the class (`Class(`, `Class{`, `new Class`, `Class` followed by a
//!   variable name). Comments and string literals never count. The `bench_` prefix, `constructor`
//!   and the snake-case spelling widen the brief's slot-name rule, and the body must still call the
//!   method: a controller ruling (E17 fix round 1, ruling 4, 2026-12-22), so reviewers do not flag
//!   it again.
//! - Exemptions: `[[exempt_cpp]] class = "…" method = "…" reason = "…"` in `bench-exempt.toml`
//!   (`method = "*"` exempts a whole class); one that names no counted member (or, with `*`, no
//!   class) is stale, and stale exemptions fail the check.
//!
//! How clang is asked: per top-level class, `clang++` parses the class's header itself (`-x c++
//! <header>`) with the flags of a translation unit that includes it (the `.cpp` with the
//! header's stem in the same directory, else the first translation unit under `app/src/` in
//! `compile_commands.json`): its arguments without the compiler, the source file, `-o`, `-c`,
//! dependency flags and the GCC-only flags in [`GCC_ONLY`], plus `-fsyntax-only -Xclang
//! -ast-dump=json -Xclang -ast-dump-filter=<qualified class>`. The header alone parses faster
//! than a translation unit and always defines its classes; the Qt headers still cost most of
//! each run (about 10 s of CPU), so the runs share the CPUs this process may use. Nested classes
//! are read from their outer class's dump. (A precompiled header does not help: clang's JSON
//! dump does not load the members of a declaration that comes from one.) `Q_INVOKABLE`, `Q_SLOTS` and `Q_SIGNALS` are made visible by defining
//! `QT_ANNOTATE_FUNCTION(x)` and `QT_ANNOTATE_ACCESS_SPECIFIER(x)` as
//! `__attribute__((annotate(#x, #x)))`: Qt's `qtmetamacros.h` writes `Q_INVOKABLE` as
//! `QT_ANNOTATE_FUNCTION(qt_invokable)`, `Q_SLOTS` as `QT_ANNOTATE_ACCESS_SPECIFIER(qt_slot)` and
//! `Q_SIGNALS` as `public QT_ANNOTATE_ACCESS_SPECIFIER(qt_signal)`, and clang copies an access
//! specifier's annotation onto every member after it. The name is repeated as the attribute's
//! argument because clang 23's JSON dump prints an `AnnotateAttr`'s arguments but not its
//! annotation text.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// One counted member: the class (qualified as clang prints it), the method name, the header it is declared in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Member {
    /// The class, qualified (`paperline::SingleInstance`).
    pub class: String,
    /// The method name (a constructor's is the class name).
    pub method: String,
    /// The header, repository-relative.
    pub header: String,
}

/// The outcome of the C++ check.
#[derive(Debug, Default)]
pub struct CppReport {
    /// Counted members.
    pub checked: usize,
    /// Counted members with no covering slot and no exemption, sorted.
    pub missing: Vec<Member>,
    /// Exemptions (`class`, `method`) naming no counted member or no class, sorted.
    pub stale: Vec<(String, String)>,
}

/// The directories whose headers are scanned, repository-relative.
const HEADER_DIRS: [&str; 2] = ["app/src", "crates/pl_bridge/include/paperline"];

/// GCC flags clang rejects, as they appear in a GCC build's `compile_commands.json` (Qt adds
/// `-mno-direct-extern-access` to every target that links it).
pub const GCC_ONLY: &[&str] = &["-mno-direct-extern-access"];

/// Members `Q_OBJECT` and `Q_GADGET` declare, by name (a member that a macro from outside the
/// repository declares is also skipped by its location: [`from_outside_macro`]).
const META_MEMBERS: [&str; 7] = [
    "metaObject",
    "qt_metacast",
    "qt_metacall",
    "qt_static_metacall",
    "tr",
    "trUtf8",
    "qt_check_for_QGADGET_macro",
];

/// The members to benchmark, from clang's JSON AST of one record (spec §16.2). `class` is the
/// record's name as the dump gives it, unqualified; [`run`] qualifies it. `root` is the
/// repository.
pub fn members_of(record: &Value, header: &str, root: &Path) -> Vec<Member> {
    let root = canonical(root);
    let class = record["name"].as_str().unwrap_or_default().to_owned();
    let mut access = if record["tagUsed"] == "class" {
        "private"
    } else {
        "public"
    };
    let mut signal_section = false;
    let mut names = BTreeSet::new();
    for node in inner(record) {
        match node["kind"].as_str() {
            Some("AccessSpecDecl") => {
                access = node["access"].as_str().unwrap_or("private");
                signal_section = annotations(node).iter().any(|a| a == "qt_signal");
            }
            Some("FunctionTemplateDecl") => {
                for templated in inner(node) {
                    if let Some(name) = counted(templated, access, signal_section, &root) {
                        names.insert(name);
                    }
                }
            }
            _ => {
                if let Some(name) = counted(node, access, signal_section, &root) {
                    names.insert(name);
                }
            }
        }
    }
    names
        .into_iter()
        .map(|method| Member {
            class: class.clone(),
            method,
            header: header.to_owned(),
        })
        .collect()
}

/// The name of `node` when it is a counted member in a section of `access` (`root`: the
/// repository, canonical).
fn counted(node: &Value, access: &str, signal_section: bool, root: &Path) -> Option<String> {
    if !matches!(
        node["kind"].as_str(),
        Some("CXXMethodDecl" | "CXXConstructorDecl")
    ) {
        return None;
    }
    let flag = |key: &str| node[key].as_bool() == Some(true);
    if flag("isImplicit") || flag("explicitlyDeleted") || flag("explicitlyDefaulted") {
        return None;
    }
    let name = node["name"].as_str()?;
    if name.starts_with("operator")
        || META_MEMBERS.contains(&name)
        || from_outside_macro(node, root)
    {
        return None;
    }
    let marks = annotations(node);
    if signal_section || marks.iter().any(|a| a == "qt_signal") {
        return None;
    }
    (access == "public" || marks.iter().any(|a| a == "qt_invokable")).then(|| name.to_owned())
}

/// Whether `node` was declared by a macro defined in a header outside the repository at `root`
/// (Qt's `Q_OBJECT`, `Q_GADGET`, `QML_*`): its location is a macro expansion spelled in a file
/// with an absolute path outside `root`. clang prints a location's `file` only when it differs
/// from the location printed before it, and the one before a member's is an expansion in the
/// class's own header, so a spelling with no `file` is in that header or in a macro of the
/// repository: such a member counts, as does one spelled in `<scratch space>` (token pasting).
fn from_outside_macro(node: &Value, root: &Path) -> bool {
    node["loc"]["spellingLoc"]["file"]
        .as_str()
        .map(Path::new)
        .is_some_and(|file| file.is_absolute() && !canonical(file).starts_with(root))
}

fn inner(node: &Value) -> &[Value] {
    node["inner"].as_array().map_or(&[], Vec::as_slice)
}

/// The annotation names on a declaration: the string argument of each `AnnotateAttr`.
fn annotations(node: &Value) -> Vec<String> {
    fn first_string(node: &Value) -> Option<String> {
        if node["kind"] == "StringLiteral" {
            let value = node["value"].as_str()?;
            return Some(value.trim_matches('"').to_owned());
        }
        inner(node).iter().find_map(first_string)
    }
    inner(node)
        .iter()
        .filter(|attr| attr["kind"] == "AnnotateAttr")
        .filter_map(first_string)
        .collect()
}

/// The private slots of a bench file that contain `QBENCHMARK` or `QBENCHMARK_ONCE`, with their
/// bodies.
pub fn bench_slots(source: &str) -> Vec<(String, String)> {
    let tokens = tokens(source);
    let text = |i: usize| tokens.get(i).map_or("", |t| t.text);
    let mut slots = Vec::new();
    let mut depth = 0usize;
    let mut section: Option<usize> = None;
    let mut i = 0;
    while i < tokens.len() {
        match text(i) {
            "{" => depth += 1,
            "}" => {
                depth = depth.saturating_sub(1);
                if section.is_some_and(|d| depth < d) {
                    section = None;
                }
            }
            word if section.is_none_or(|d| d == depth) => {
                if let Some((is_private_slots, next)) = access_spec(&tokens, i) {
                    section = is_private_slots.then_some(depth);
                    i = next;
                    continue;
                }
                if section == Some(depth)
                    && word == "void"
                    && is_ident(text(i + 1))
                    && text(i + 2) == "("
                    && text(i + 3) == ")"
                {
                    let mut open = i + 4;
                    while open < tokens.len() && !matches!(text(open), "{" | ";") {
                        open += 1;
                    }
                    if text(open) == "{" {
                        let close = matching(&tokens, open);
                        if tokens[open + 1..close]
                            .iter()
                            .any(|t| matches!(t.text, "QBENCHMARK" | "QBENCHMARK_ONCE"))
                        {
                            let body = &source[tokens[open].end..tokens[close].start];
                            slots.push((text(i + 1).to_owned(), body.to_owned()));
                        }
                        i = close + 1;
                        continue;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    slots
}

/// When the tokens at `i` are an access specifier (`public:`, `private slots:`, `signals:`, …):
/// whether it opens private slots, and the index after its `:`.
fn access_spec(tokens: &[Token], i: usize) -> Option<(bool, usize)> {
    let text = |i: usize| tokens.get(i).map_or("", |t| t.text);
    match text(i) {
        "public" | "protected" | "private" => {
            if text(i + 1) == ":" {
                Some((false, i + 2))
            } else if matches!(text(i + 1), "slots" | "Q_SLOTS") && text(i + 2) == ":" {
                Some((text(i) == "private", i + 3))
            } else {
                None
            }
        }
        "signals" | "Q_SIGNALS" if text(i + 1) == ":" => Some((false, i + 2)),
        _ => None,
    }
}

/// The index of the token closing the brace at `open` (the last token when it is not closed).
fn matching(tokens: &[Token], open: usize) -> usize {
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate().skip(open) {
        match token.text {
            "{" => depth += 1,
            "}" => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    tokens.len() - 1
}

/// Whether a slot covers a member (the matching rules above).
pub fn covers(slot: &str, body: &str, member: &Member) -> bool {
    let class = short_class(&member.class);
    let is_constructor = member.method == class;
    let keys: Vec<String> = if is_constructor {
        vec!["construct".to_owned(), "constructor".to_owned()]
    } else {
        vec![member.method.clone(), snake_case(&member.method)]
    };
    let names = [Some(slot), slot.strip_prefix("bench_")];
    let named = names.iter().flatten().any(|name| {
        keys.iter().any(|key| {
            let prefixed = format!("{class}_{key}");
            [key.as_str(), prefixed.as_str()]
                .iter()
                .any(|k| *name == *k || name.strip_prefix(k).is_some_and(|r| r.starts_with('_')))
        })
    });
    if !named {
        return false;
    }
    let tokens = tokens(body);
    let text = |i: usize| tokens.get(i).map_or("", |t| t.text);
    (0..tokens.len()).any(|i| {
        if is_constructor {
            (text(i) == class && (matches!(text(i + 1), "(" | "{") || is_ident(text(i + 1))))
                || (text(i) == "new" && text(i + 1) == class)
        } else {
            text(i) == member.method && text(i + 1) == "(" && text(i.wrapping_sub(1)) != "~"
        }
    })
}

/// `openDocument` as `open_document`.
fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// The class name without namespaces, enclosing classes or template arguments.
fn short_class(qualified: &str) -> &str {
    let name = qualified.rsplit("::").next().unwrap_or(qualified);
    name.split('<').next().unwrap_or(name)
}

/// One scanned class: its qualified name, the names from the outermost class inward (to find a
/// nested class in its outer class's dump), its header, and whether a plain identifier came
/// before its name (`Head::Definition::typed`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Class {
    qualified: String,
    path: Vec<String>,
    header: String,
    typed: bool,
}

/// The whole gate: classes in the scanned headers, clang per class with the compile command of a translation unit
/// that includes the header, matching against tests/cpp/tst_<name>_bench.cpp, exemptions.
pub fn run(
    root: &Path,
    compile_commands: &Path,
    exempt: &BTreeSet<(String, String)>,
) -> Result<CppReport, String> {
    let commands = load_commands(compile_commands)?;
    let mut classes = Vec::new();
    for dir in HEADER_DIRS {
        for header in headers_in(root, dir)? {
            let source = std::fs::read_to_string(root.join(&header))
                .map_err(|e| format!("{header}: {e}"))?;
            for (qualified, path, typed) in
                classes_in(&source).map_err(|e| format!("{header}: {e}"))?
            {
                classes.push(Class {
                    qualified,
                    path,
                    header: header.clone(),
                    typed,
                });
            }
        }
    }
    if classes.is_empty() {
        return Err(format!("no C++ class found in {}", HEADER_DIRS.join(", ")));
    }
    // One clang run per top-level class (a nested class is read from its outer class's dump).
    let outer: Vec<&Class> = classes.iter().filter(|c| c.path.len() == 1).collect();
    let dumps = parallel(&outer, |class| {
        dump_class(root, &commands, &class.header, &class.qualified)
    });
    let mut by_outer = BTreeMap::new();
    for (class, dump) in outer.iter().zip(dumps) {
        by_outer.insert((class.header.as_str(), class.path[0].as_str()), dump?);
    }
    let mut members = BTreeSet::new();
    // The scanned names that are classes: all but the variables clang names below.
    let mut defined = vec![true; classes.len()];
    for (class, defined) in classes.iter().zip(&mut defined) {
        let dump = by_outer
            .get(&(class.header.as_str(), class.path[0].as_str()))
            .ok_or_else(|| format!("{}: {} has no outer class", class.header, class.qualified))?;
        let Some(record) = find_record(dump, root, &class.header, &class.path) else {
            // `struct timespec when{};` reads like `class EXPORT Name {`: where clang defines no
            // class of that name but declares a variable or data member of it, the scan read a
            // declaration of an elaborated type, which is no class (G74, E17 re-review N3).
            if class.typed && declares_variable(dump, root, &class.header, &class.path) {
                *defined = false;
                continue;
            }
            return Err(format!(
                "{}: clang printed no definition of {}",
                class.header, class.qualified
            ));
        };
        for member in members_of(record, &class.header, root) {
            members.insert(Member {
                class: class.qualified.clone(),
                ..member
            });
        }
    }
    let mut slots: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut missing = Vec::new();
    for member in &members {
        let bench = bench_file(&member.header);
        if !slots.contains_key(&bench) {
            let found = match std::fs::read_to_string(root.join(&bench)) {
                Ok(source) => bench_slots(&source),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(e) => return Err(format!("{bench}: {e}")),
            };
            slots.insert(bench.clone(), found);
        }
        let exempted = exempt.contains(&(member.class.clone(), member.method.clone()))
            || exempt.contains(&(member.class.clone(), "*".to_owned()));
        let covered = slots[&bench]
            .iter()
            .any(|(slot, body)| covers(slot, body, member));
        if !exempted && !covered {
            missing.push(member.clone());
        }
    }
    let stale = exempt
        .iter()
        .filter(|(class, method)| {
            if method == "*" {
                !classes
                    .iter()
                    .zip(&defined)
                    .any(|(c, defined)| *defined && &c.qualified == class)
            } else {
                !members
                    .iter()
                    .any(|m| &m.class == class && &m.method == method)
            }
        })
        .cloned()
        .collect();
    Ok(CppReport {
        checked: members.len(),
        missing,
        stale,
    })
}

/// `tests/cpp/tst_<name>_bench.cpp` for `<dir>/<name>.h`.
fn bench_file(header: &str) -> String {
    let name = header.rsplit('/').next().unwrap_or(header);
    let stem = name.strip_suffix(".h").unwrap_or(name);
    format!("tests/cpp/tst_{stem}_bench.cpp")
}

/// The `*.h` files of `dir` (repository-relative, sorted); none when `dir` does not exist.
fn headers_in(root: &Path, dir: &str) -> Result<Vec<String>, String> {
    let entries = match std::fs::read_dir(root.join(dir)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{dir}: {e}")),
    };
    let mut headers = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{dir}: {e}"))?;
        let name = entry.file_name();
        if let Some(name) = name.to_str().filter(|n| n.ends_with(".h"))
            && entry.path().is_file()
        {
            headers.push(format!("{dir}/{name}"));
        }
    }
    headers.sort();
    Ok(headers)
}

/// One class the scan found: (qualified name, names from the outermost class inward, whether a
/// plain identifier came before the name). A `typed` one may be a variable of an elaborated type
/// (`struct timespec when{};`), which only clang can tell from `class lower_export Name {`:
/// [`run`] asks it.
type Scanned = (String, Vec<String>, bool);

/// The publicly reachable classes and structs a header defines.
fn classes_in(source: &str) -> Result<Vec<Scanned>, String> {
    enum Scope {
        Namespace(Vec<String>),
        Class { name: String, public: bool },
        Block,
    }
    let tokens = tokens(source);
    let text = |i: usize| tokens.get(i).map_or("", |t| t.text);
    let mut scopes: Vec<Scope> = Vec::new();
    let mut found = Vec::new();
    let mut pending: Option<Scope> = None;
    let mut i = 0;
    while i < tokens.len() {
        let word = text(i);
        match word {
            "{" => scopes.push(pending.take().unwrap_or(Scope::Block)),
            "}" => {
                scopes.pop();
            }
            ";" => pending = None,
            "namespace" => {
                let mut names = Vec::new();
                let mut j = i + 1;
                while is_ident(text(j)) {
                    names.push(text(j).to_owned());
                    j += if text(j + 1) == "::" { 2 } else { 1 };
                }
                if text(j) == "{" {
                    pending = Some(Scope::Namespace(names));
                    i = j;
                    continue;
                }
            }
            "enum" => {
                // An enum's body is a plain block, and `enum class` is not a class.
                i += if matches!(text(i + 1), "class" | "struct") {
                    2
                } else {
                    1
                };
                continue;
            }
            "friend" => {
                // `friend class X;` declares nothing here.
                i += if matches!(text(i + 1), "class" | "struct") {
                    2
                } else {
                    1
                };
                continue;
            }
            "extern" if text(i + 1) == "{" => {
                // `extern "C" {` (the tokens leave the string out): its body is namespace scope.
                pending = Some(Scope::Namespace(Vec::new()));
            }
            "class" | "struct" => match class_head(&tokens, i + 1) {
                Head::Other => {}
                Head::Unreadable => {
                    let line = source[..tokens[i].start].matches('\n').count() + 1;
                    return Err(format!(
                        "line {line}: a class definition the scan cannot read (a template \
                         specialization or a qualified name); define the class under its own name"
                    ));
                }
                Head::Definition { name, open, typed } => {
                    let name = text(name).to_owned();
                    let reachable = scopes.iter().all(|s| match s {
                        Scope::Class { public, .. } => *public,
                        Scope::Namespace(_) => true,
                        Scope::Block => false,
                    });
                    if reachable {
                        let mut qualified = Vec::new();
                        let mut path = Vec::new();
                        for scope in &scopes {
                            match scope {
                                Scope::Namespace(names) => qualified.extend(names.iter().cloned()),
                                Scope::Class { name, .. } => {
                                    qualified.push(name.clone());
                                    path.push(name.clone());
                                }
                                Scope::Block => {}
                            }
                        }
                        qualified.push(name.clone());
                        path.push(name.clone());
                        found.push((qualified.join("::"), path, typed));
                    }
                    pending = Some(Scope::Class {
                        name,
                        public: word == "struct",
                    });
                    i = open;
                    continue;
                }
            },
            "Q_OBJECT" | "Q_GADGET" | "Q_GADGET_EXPORT" => {
                // These macros end in `private:`.
                if let Some(Scope::Class { public, .. }) = scopes.last_mut() {
                    *public = false;
                }
            }
            _ => {
                if let Some(Scope::Class { public, .. }) = scopes.last_mut()
                    && let Some((_, next)) = access_spec(&tokens, i)
                {
                    *public = matches!(word, "public" | "signals" | "Q_SIGNALS");
                    i = next;
                    continue;
                }
            }
        }
        i += 1;
    }
    Ok(found)
}

/// What follows a `class` or `struct` keyword (tokens from `start`).
enum Head {
    /// A definition: the token index of its name and of its `{`. Attributes (`[[…]]`), macros and
    /// calls (`EXPORT_MACRO`, `alignas(16)`) may come before the name, `final` and a base clause
    /// after it. `typed`: a plain identifier came before the name, as a macro does in `class
    /// lower_export Name {` and a type does in `struct timespec when{};` (a variable or data
    /// member of an elaborated type with a brace initialiser); the tokens cannot tell the two
    /// apart, so [`run`] takes clang's word for it.
    Definition {
        name: usize,
        open: usize,
        typed: bool,
    },
    /// The definition of a template specialization (`class Foo<int> {`) or of a qualified name
    /// (`class Outer::Inner {`): the scan does not read these, so it refuses them.
    Unreadable,
    /// No definition: a forward declaration, an elaborated type (`struct stat *p`, `struct
    /// timespec now() const {`), a template parameter, an anonymous class.
    Other,
}

/// Words that end the search for a class's name: `final` follows the name; the others follow a
/// type or a function's parameters in a declaration (`struct timespec const when{};`, `struct
/// timespec now() const {`), and none names a class.
const NOT_NAMES: [&str; 7] = [
    "final", "override", "const", "volatile", "noexcept", "try", "requires",
];

fn class_head(tokens: &[Token], start: usize) -> Head {
    let text = |i: usize| tokens.get(i).map_or("", |t| t.text);
    // The token after the brackets that open at `open` and close with their match.
    let after = |open: usize, left: &str, right: &str| {
        let mut depth = 0usize;
        for (i, token) in tokens.iter().enumerate().skip(open) {
            if token.text == left {
                depth += 1;
            } else if token.text == right {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
        }
        tokens.len()
    };
    // The `{` or `;` that comes first from `from`, if it is a `{`.
    let body = |from: usize| {
        (from..tokens.len())
            .find(|&k| matches!(text(k), "{" | ";"))
            .filter(|&k| text(k) == "{")
    };
    let mut j = start;
    let mut name = None;
    let mut typed = false;
    loop {
        if text(j) == "[" && text(j + 1) == "[" {
            j = after(j, "[", "]");
        } else if is_ident(text(j)) && !NOT_NAMES.contains(&text(j)) {
            // The plain identifier read so far is not the name.
            typed |= name.is_some();
            if text(j + 1) == "(" {
                j = after(j + 1, "(", ")");
                name = None;
            } else {
                name = Some(j);
                j += 1;
            }
        } else {
            break;
        }
    }
    let Some(name) = name else {
        return Head::Other;
    };
    match text(j) {
        "{" | ":" | "final" => {
            body(j).map_or(Head::Other, |open| Head::Definition { name, open, typed })
        }
        "<" | "::" => {
            let mut k = j;
            loop {
                if text(k) == "<" {
                    k = after(k, "<", ">");
                } else if text(k) == "::" && is_ident(text(k + 1)) {
                    k += 2;
                } else {
                    break;
                }
            }
            if matches!(text(k), "{" | ":" | "final") && body(k).is_some() {
                Head::Unreadable
            } else {
                Head::Other
            }
        }
        _ => Head::Other,
    }
}

/// One entry of `compile_commands.json`: the working directory, the source file, the arguments.
struct CompileCommand {
    directory: PathBuf,
    file: PathBuf,
    arguments: Vec<String>,
}

fn load_commands(path: &Path) -> Result<Vec<CompileCommand>, String> {
    let shown = path.display();
    let source = std::fs::read_to_string(path).map_err(|e| format!("{shown}: {e}"))?;
    let entries: Vec<Value> = serde_json::from_str(&source).map_err(|e| format!("{shown}: {e}"))?;
    let mut commands = Vec::new();
    for entry in entries {
        let field = |key: &str| {
            entry[key]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{shown}: an entry has no string `{key}`"))
        };
        let directory = PathBuf::from(field("directory")?);
        let file = directory.join(field("file")?);
        let arguments = match entry["arguments"].as_array() {
            Some(args) => args
                .iter()
                .map(|a| a.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| format!("{shown}: `arguments` holds a non-string"))?,
            None => shell_words(&field("command")?)
                .map_err(|e| format!("{shown}: {}: {e}", file.display()))?,
        };
        commands.push(CompileCommand {
            directory,
            file,
            arguments,
        });
    }
    Ok(commands)
}

/// Splits a `compile_commands.json` `command` into words as a POSIX shell does (no expansions).
fn shell_words(command: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => words.extend(word.take()),
            '\\' => {
                let next = chars.next().ok_or("a trailing backslash")?;
                word.get_or_insert_default().push(next);
            }
            '\'' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next().ok_or("an unclosed single quote")? {
                        '\'' => break,
                        c => w.push(c),
                    }
                }
            }
            '"' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next().ok_or("an unclosed double quote")? {
                        '"' => break,
                        '\\' => {
                            let next = chars.next().ok_or("an unclosed double quote")?;
                            if !matches!(next, '"' | '\\' | '$' | '`') {
                                w.push('\\');
                            }
                            w.push(next);
                        }
                        c => w.push(c),
                    }
                }
            }
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Ok(words)
}

/// Runs `job` on every item, on as many threads as this process may use (its CPU affinity),
/// and returns the results in item order.
fn parallel<T: Sync, R: Send>(items: &[T], job: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(items.len())
        .max(1);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut results: Vec<(usize, R)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        done.push((i, job(item)));
                    }
                    done
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
            .collect()
    });
    results.sort_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, r)| r).collect()
}

/// The JSON values clang prints for `-ast-dump-filter=<qualified>` over the header itself, parsed
/// with the flags of a translation unit that includes it: the `.cpp` with the header's stem in
/// the same directory, else the first translation unit under `app/src/`. Parsing the header
/// rather than that translation unit costs less and always defines the header's classes.
fn dump_class(
    root: &Path,
    commands: &[CompileCommand],
    header: &str,
    qualified: &str,
) -> Result<Vec<Value>, String> {
    let stem_cpp = canonical(&root.join(header).with_extension("cpp"));
    let app_src = canonical(&root.join("app/src"));
    let command = commands
        .iter()
        .find(|c| canonical(&c.file) == stem_cpp)
        .or_else(|| {
            commands
                .iter()
                .find(|c| canonical(&c.file).starts_with(&app_src))
        })
        .ok_or_else(|| {
            format!("{header}: compile_commands.json has no translation unit under app/src")
        })?;
    clang_dump(command, &canonical(&root.join(header)), qualified)
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

/// Runs clang over `header` with the flags of one compile command, with the AST dump of
/// `qualified`.
fn clang_dump(
    command: &CompileCommand,
    header: &Path,
    qualified: &str,
) -> Result<Vec<Value>, String> {
    let source = canonical(&command.file);
    let mut args = Vec::new();
    let mut skip_next = false;
    for arg in command.arguments.iter().skip(1) {
        if skip_next {
            skip_next = false;
            continue;
        }
        match arg.as_str() {
            "-o" | "-MF" | "-MT" | "-MQ" | "-MJ" => skip_next = true,
            "-c" | "-M" | "-MM" | "-MD" | "-MMD" | "-MP" | "-MG" => {}
            a if GCC_ONLY.contains(&a) => {}
            a if a.starts_with("-o") && a.len() > 2 => {}
            a if !a.starts_with('-') && canonical(&command.directory.join(a)) == source => {}
            _ => args.push(arg.clone()),
        }
    }
    args.extend(
        [
            "-fsyntax-only",
            "-Wno-pragma-once-outside-header",
            "-Xclang",
            "-ast-dump=json",
            "-Xclang",
            &format!("-ast-dump-filter={qualified}"),
            "-DQT_ANNOTATE_FUNCTION(x)=__attribute__((annotate(#x, #x)))",
            "-DQT_ANNOTATE_ACCESS_SPECIFIER(x)=__attribute__((annotate(#x, #x)))",
            "-Wno-unknown-warning-option",
            "-Qunused-arguments",
            "-x",
            "c++",
        ]
        .map(str::to_owned),
    );
    args.push(header.display().to_string());
    let file = header.display();
    let output = Command::new("clang++")
        .args(&args)
        .current_dir(&command.directory)
        .output()
        .map_err(|e| format!("clang++ (for {qualified} in {file}): {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first: Vec<&str> = stderr
            .lines()
            .filter(|l| l.contains("error"))
            .take(3)
            .collect();
        return Err(format!(
            "clang++ failed for {qualified} in {file} ({}): {}",
            output.status,
            first.join(" | ")
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::Deserializer::from_str(&stdout)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("clang++ AST of {qualified} in {file}: {e}"))
}

/// The complete definition of the class at `path` (outermost first) in the dump, declared in
/// `header`: a top-level record (or a class template's record) whose location is the header,
/// then each nested record by name.
fn find_record<'v>(
    values: &'v [Value],
    root: &Path,
    header: &str,
    path: &[String],
) -> Option<&'v Value> {
    let defines = |node: &Value, name: &str| {
        node["kind"] == "CXXRecordDecl"
            && node["name"] == name
            && node["completeDefinition"].as_bool() == Some(true)
    };
    let header = canonical(&root.join(header));
    let mut record = values.iter().find_map(|value| {
        if !located_in(value, &header) {
            return None;
        }
        if defines(value, &path[0]) {
            return Some(value);
        }
        (value["kind"] == "ClassTemplateDecl" && value["name"] == path[0].as_str())
            .then(|| inner(value).iter().find(|n| defines(n, &path[0])))
            .flatten()
    })?;
    for name in &path[1..] {
        record = inner(record).iter().find(|n| defines(n, name))?;
    }
    Some(record)
}

/// Whether the dump declares the last name of `path` as a variable or a data member (`VarDecl`,
/// `FieldDecl`) where the scan read a class: at the top level in `header`, or in the class the
/// names before it lead to.
fn declares_variable(values: &[Value], root: &Path, header: &str, path: &[String]) -> bool {
    let Some((name, outer)) = path.split_last() else {
        return false;
    };
    let variable = |node: &Value| {
        matches!(node["kind"].as_str(), Some("VarDecl" | "FieldDecl"))
            && node["name"] == name.as_str()
    };
    if outer.is_empty() {
        let header = canonical(&root.join(header));
        values
            .iter()
            .any(|value| located_in(value, &header) && variable(value))
    } else {
        find_record(values, root, header, outer)
            .is_some_and(|record| inner(record).iter().any(variable))
    }
}

/// Whether a top-level dump value is located in `header` (canonical).
fn located_in(value: &Value, header: &Path) -> bool {
    loc_file(value).is_some_and(|file| {
        canonical(Path::new(file)) == header
            || (Path::new(file).is_relative() && header.ends_with(file.trim_start_matches("./")))
    })
}

/// The file of a top-level dump value's location (each dump starts by naming its file).
fn loc_file(value: &Value) -> Option<&str> {
    let loc = &value["loc"];
    loc["file"]
        .as_str()
        .or_else(|| loc["expansionLoc"]["file"].as_str())
        .or_else(|| loc["spellingLoc"]["file"].as_str())
}

/// One token of C++ source: an identifier or number, `::`, or one punctuation character.
#[derive(Debug, Clone, Copy)]
struct Token<'s> {
    text: &'s str,
    start: usize,
    end: usize,
}

fn is_ident(text: &str) -> bool {
    text.bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
}

/// The tokens of `source`, without comments, string and character literals and preprocessor lines.
fn tokens(source: &str) -> Vec<Token<'_>> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if line_start && b == b'#' {
            // A preprocessor line, with its continuations.
            while i < bytes.len() && bytes[i] != b'\n' {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            continue;
        }
        line_start = false;
        if source[i..].starts_with("//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if source[i..].starts_with("/*") {
            i = source[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |e| i + 2 + e + 2);
        } else if b == b'R' && bytes.get(i + 1) == Some(&b'"') {
            // A raw string: R"delim( … )delim".
            let open = source[i + 2..].find('(').map_or(bytes.len(), |p| i + 2 + p);
            let close = format!("){}\"", &source[i + 2..open.min(bytes.len())]);
            i = source[open.min(bytes.len())..]
                .find(&close)
                .map_or(bytes.len(), |p| open + p + close.len());
        } else if b == b'"' || b == b'\'' {
            i += 1;
            while i < bytes.len() && bytes[i] != b {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
        } else if b.is_ascii_alphanumeric() || b == b'_' {
            let start = i;
            let number = b.is_ascii_digit();
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || (number && matches!(bytes[i], b'\'' | b'.')))
            {
                i += 1;
            }
            tokens.push(Token {
                text: &source[start..i],
                start,
                end: i,
            });
        } else {
            let len = if source[i..].starts_with("::") {
                2
            } else {
                source[i..].chars().next().map_or(1, char::len_utf8)
            };
            tokens.push(Token {
                text: &source[i..i + len],
                start: i,
                end: i + len,
            });
            i += len;
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = r#"
#ifndef QT_ANNOTATE_FUNCTION
#define QT_ANNOTATE_FUNCTION(x)
#endif
#ifndef QT_ANNOTATE_ACCESS_SPECIFIER
#define QT_ANNOTATE_ACCESS_SPECIFIER(x)
#endif
#define Q_INVOKABLE QT_ANNOTATE_FUNCTION(qt_invokable)
#define Q_SIGNALS public QT_ANNOTATE_ACCESS_SPECIFIER(qt_signal)
class Widget {
public:
    Widget();
    ~Widget();
    int size() const;
    Widget &operator=(const Widget &) = delete;
    void reset();
Q_SIGNALS:
    void changed();
private:
    Q_INVOKABLE int hidden(int x);
    void secret();
};
"#;

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        std::fs::create_dir_all(root.join("app/src")).unwrap();
        std::fs::create_dir_all(root.join("tests/cpp")).unwrap();
        std::fs::write(root.join("app/src/widget.h"), HEADER).unwrap();
        std::fs::write(
            root.join("app/src/widget.cpp"),
            "#include \"widget.h\"\nWidget::Widget() {}\nWidget::~Widget() {}\n",
        )
        .unwrap();
        let commands = serde_json::json!([{
            "directory": root.join("app/src"),
            "command": format!("clang++ -std=c++20 -c {} -o widget.o", root.join("app/src/widget.cpp").display()),
            "file": root.join("app/src/widget.cpp"),
        }]);
        let cc = root.join("compile_commands.json");
        std::fs::write(&cc, serde_json::to_vec(&commands).unwrap()).unwrap();
        (t, cc)
    }

    #[test]
    fn counted_members_follow_the_rules() {
        let (t, cc) = fixture();
        std::fs::write(t.path().join("tests/cpp/tst_widget_bench.cpp"), "").unwrap();
        let report = run(t.path(), &cc, &BTreeSet::new()).unwrap();
        let names: Vec<_> = report.missing.iter().map(|m| m.method.as_str()).collect();
        assert_eq!(
            names,
            vec!["Widget", "hidden", "reset", "size"],
            "constructor, invokable, public; not ~, operator=, signal or private"
        );
        assert_eq!(report.checked, 4);
    }

    #[test]
    fn slots_cover_when_named_and_calling() {
        let (t, cc) = fixture();
        std::fs::write(
            t.path().join("tests/cpp/tst_widget_bench.cpp"),
            "class B : public QObject {\nprivate slots:\n    void construct() { QBENCHMARK { Widget w; } }\n    void size_empty() { Widget w; QBENCHMARK { QCOMPARE(w.size(), 0); } }\n    void Widget_reset() { Widget w; QBENCHMARK { w.size(); } }\n    void hidden() { QVERIFY(true); }\n};\n",
        )
        .unwrap();
        let report = run(t.path(), &cc, &BTreeSet::new()).unwrap();
        let names: Vec<_> = report.missing.iter().map(|m| m.method.as_str()).collect();
        assert_eq!(
            names,
            vec!["hidden", "reset"],
            "hidden has no QBENCHMARK; Widget_reset never calls reset()"
        );
    }

    #[test]
    fn exemptions_cover_members_and_whole_classes() {
        let (t, cc) = fixture();
        std::fs::write(t.path().join("tests/cpp/tst_widget_bench.cpp"), "").unwrap();
        let one = BTreeSet::from([("Widget".to_owned(), "size".to_owned())]);
        assert_eq!(run(t.path(), &cc, &one).unwrap().missing.len(), 3);
        let all = BTreeSet::from([("Widget".to_owned(), "*".to_owned())]);
        assert!(run(t.path(), &cc, &all).unwrap().missing.is_empty());
    }

    fn member(class: &str, method: &str) -> Member {
        Member {
            class: class.to_owned(),
            method: method.to_owned(),
            header: "app/src/widget.h".to_owned(),
        }
    }

    #[test]
    fn slot_names_take_the_bench_prefix_and_constructor_and_calls_ignore_comments() {
        let ctor = member("ns::Widget", "Widget");
        let size = member("ns::Widget", "size");
        assert!(covers("bench_Widget_constructor", " Widget w; ", &ctor));
        assert!(covers(
            "bench_constructor",
            " auto *w = new Widget; ",
            &ctor
        ));
        assert!(covers("construct_and_destroy", " Widget{}; ", &ctor));
        assert!(!covers(
            "construct",
            " Widget::kMax; std::unique_ptr<Widget> p; ",
            &ctor
        ));
        assert!(covers("bench_size_empty", " w.size(); ", &size));
        assert!(covers("bench_Widget_size", " w.size (); ", &size));
        assert!(!covers("bench_sizes", " w.size(); ", &size), "another name");
        assert!(!covers(
            "size",
            " // w.size();\n\"size()\"; w.resize(); ",
            &size
        ));
        let open = member("WindowManager", "openDocument");
        assert!(covers(
            "bench_open_document_twice",
            " m.openDocument(d); ",
            &open
        ));
        assert!(covers(
            "WindowManager_open_document",
            " m.openDocument(d); ",
            &open
        ));
        assert!(!covers("bench_opendocument", " m.openDocument(d); ", &open));
    }

    #[test]
    fn classes_are_qualified_definitions_reachable_from_outside() {
        let header = "#define X class Fake {\nnamespace a::b {\nclass Fwd;\nenum class E : int { A };\n\
            template <typename T, class U = int> class T1 : public U { friend class a::Other; };\n\
            class X final : public Y<Z> {\n    Q_OBJECT\n    struct Hidden { void f(); };\npublic:\n    struct In {\n        struct Deep {};\n    };\nprotected:\n    class Prot {};\n};\n\
            // class Commented {\n}\nstruct S { int f() { struct Local {}; return 0; } };\n";
        let found: Vec<String> = classes_in(header)
            .unwrap()
            .into_iter()
            .map(|(q, _, _)| q)
            .collect();
        assert_eq!(
            found,
            vec![
                "a::b::T1",
                "a::b::X",
                "a::b::X::In",
                "a::b::X::In::Deep",
                "S"
            ]
        );
        assert_eq!(
            classes_in(header).unwrap()[3].1,
            vec!["X".to_owned(), "In".to_owned(), "Deep".to_owned()]
        );
    }

    #[test]
    fn slots_signals_and_invokables_are_read_from_the_ast_and_stale_exemptions_reported() {
        let (t, cc) = fixture();
        let header = format!(
            "{HEADER}#define Q_SLOTS QT_ANNOTATE_ACCESS_SPECIFIER(qt_slot)\n\
             #define Q_SIGNAL QT_ANNOTATE_FUNCTION(qt_signal)\n\
             namespace ns {{\nclass Gadget {{\npublic Q_SLOTS:\n    void pubSlot();\nprivate Q_SLOTS:\n    void privSlot();\n    Q_INVOKABLE void privInvokable();\n\
             public:\n    Q_SIGNAL void marked();\n    template <typename T> void generic(T);\n    struct Inner {{ Inner(); void inner(); }};\nprivate:\n    struct Hidden {{ void h(); }};\n}};\n}}\n"
        );
        std::fs::write(t.path().join("app/src/widget.h"), header).unwrap();
        let exempt = BTreeSet::from([
            ("Widget".to_owned(), "*".to_owned()),
            ("ns::Gadget".to_owned(), "privSlot".to_owned()),
            ("ns::Gone".to_owned(), "*".to_owned()),
        ]);
        let report = run(t.path(), &cc, &exempt).unwrap();
        let names: Vec<String> = report
            .missing
            .iter()
            .map(|m| format!("{}::{}", m.class, m.method))
            .collect();
        assert_eq!(
            names,
            vec![
                "ns::Gadget::generic",
                "ns::Gadget::privInvokable",
                "ns::Gadget::pubSlot",
                "ns::Gadget::Inner::Inner",
                "ns::Gadget::Inner::inner",
            ]
        );
        assert_eq!(report.checked, 9, "4 of Widget, 3 of Gadget, 2 of Inner");
        assert_eq!(
            report.stale,
            vec![
                ("ns::Gadget".to_owned(), "privSlot".to_owned()),
                ("ns::Gone".to_owned(), "*".to_owned())
            ]
        );
    }

    #[test]
    fn compile_commands_are_split_as_a_shell_splits_them() {
        assert_eq!(
            shell_words(r#"c++ -DA=\"x\" 'b c' "d\"e\n" f\ g"#).unwrap(),
            vec!["c++", "-DA=\"x\"", "b c", "d\"e\\n", "f g"]
        );
        assert!(shell_words("c++ 'open").is_err());
    }

    #[test]
    fn bench_slots_finds_only_private_slots_with_qbenchmark() {
        let src = "class B {\npublic:\n    void pub() { QBENCHMARK {} }\nprivate slots:\n    void a() { QBENCHMARK { f(); } }\n    void b() { f(); }\n};\n";
        assert_eq!(
            bench_slots(src),
            vec![("a".to_owned(), " QBENCHMARK { f(); } ".to_owned())]
        );
    }

    // E17 fix round 1, review M1.
    #[test]
    fn a_qbenchmark_once_slot_is_a_benchmark() {
        let src = "class B {\nprivate slots:\n    void once() { QBENCHMARK_ONCE { f(); } }\n};\n";
        assert_eq!(
            bench_slots(src),
            vec![("once".to_owned(), " QBENCHMARK_ONCE { f(); } ".to_owned())]
        );
    }

    /// A fixture whose `app/src/widget.h` is `header`, compiled with `-I<include>`.
    fn fixture_with(header: &str, include: &Path) -> (tempfile::TempDir, std::path::PathBuf) {
        let (t, _) = fixture();
        let root = t.path();
        std::fs::write(root.join("app/src/widget.h"), header).unwrap();
        std::fs::write(root.join("tests/cpp/tst_widget_bench.cpp"), "").unwrap();
        let commands = serde_json::json!([{
            "directory": root.join("app/src"),
            "command": format!(
                "clang++ -std=c++20 -I{} -c {} -o widget.o",
                include.display(),
                root.join("app/src/widget.cpp").display()
            ),
            "file": root.join("app/src/widget.cpp"),
        }]);
        let cc = root.join("compile_commands.json");
        std::fs::write(&cc, serde_json::to_vec(&commands).unwrap()).unwrap();
        (t, cc)
    }

    // E17 fix round 1, review M2: Q_GADGET's public `qt_check_for_QGADGET_macro()`, and any member
    // a macro from a header outside the repository declares (Qt's Q_OBJECT, Q_GADGET, QML_*), is
    // no API of the class; a member a macro of the repository declares still is.
    #[test]
    fn members_declared_by_a_macro_from_outside_the_repository_are_not_counted() {
        let qt = tempfile::tempdir().unwrap();
        std::fs::write(
            qt.path().join("fakeqt.h"),
            "#define FAKE_GADGET public: void qt_check_for_QGADGET_macro(); void qt_qmlMarker_x(); private:\n",
        )
        .unwrap();
        let header = "#include \"fakeqt.h\"\n#define LOCAL_MEMBERS public: void declaredByLocalMacro();\n\
            struct Gadget {\n    FAKE_GADGET\npublic:\n    Gadget();\n    LOCAL_MEMBERS\n};\n\
            struct Literal {\n    void qt_check_for_QGADGET_macro();\n    void kept();\n};\n";
        let (t, cc) = fixture_with(header, qt.path());
        let report = run(t.path(), &cc, &BTreeSet::new()).unwrap();
        let names: Vec<String> = report
            .missing
            .iter()
            .map(|m| format!("{}::{}", m.class, m.method))
            .collect();
        assert_eq!(
            names,
            vec![
                "Gadget::Gadget",
                "Gadget::declaredByLocalMacro",
                "Literal::kept"
            ]
        );
    }

    // E17 fix round 1, review M3: the scan reads export macros, attributes and `extern "C"`
    // blocks, and refuses a class definition it cannot read instead of skipping it.
    #[test]
    fn the_class_scan_reads_macros_and_extern_blocks_and_refuses_forms_it_cannot_read() {
        let header = "extern \"C\" {\nstruct C { void f(); };\n}\n\
            class EXPORT_MACRO Exported : public Base {\n};\n\
            class alignas(16) [[nodiscard]] EXPORT(x) Aligned final {};\n\
            struct stat *info();\nstd::vector<struct Item> items{};\n\
            struct Bits { struct Flags flags : 3; };\ntemplate <class T, class... U> class Tpl;\n";
        let found: Vec<String> = classes_in(header)
            .unwrap()
            .into_iter()
            .map(|(q, _, _)| q)
            .collect();
        assert_eq!(found, vec!["C", "Exported", "Aligned", "Bits"]);
        for (source, line) in [
            ("namespace a {\n\ntemplate <> class Foo<int> {\n};\n}\n", 3),
            ("class Outer::Inner : public Base {\n};\n", 1),
        ] {
            let error = classes_in(source).unwrap_err();
            assert!(
                error.starts_with(&format!("line {line}: ")),
                "{source:?}: {error}"
            );
        }
    }

    // Code under `#if 0` is tokenized but never defined, so clang has no definition: an error.
    #[test]
    fn a_class_clang_does_not_define_is_an_error() {
        let header = "#if 0\nclass Gone {\npublic:\n    void f();\n};\n#endif\nclass Here { public: void g(); };\n";
        let (t, cc) = fixture_with(header, Path::new("/nonexistent"));
        let error = run(t.path(), &cc, &BTreeSet::new()).unwrap_err();
        assert!(
            error.contains("clang printed no definition of Gone"),
            "{error}"
        );
    }

    // G74 (E17 re-review N3): a variable or public member of an elaborated type with a brace
    // initialiser (`struct stamp when{};`) and an inline member function returning one
    // (`struct stamp now() const {`) are no classes. A class whose export macro is not in capitals
    // is still a class, and a declaration clang never sees (`#if 0`) is still an error.
    #[test]
    fn variables_and_functions_of_an_elaborated_type_are_no_classes() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("stamp.h"),
            "struct stamp { long s; };\n",
        )
        .unwrap();
        let header = "#include \"stamp.h\"\n#define lower_export\n\
            namespace ns {\nstruct stamp when{};\nstruct stamp const fixed{1};\n}\n\
            struct Holder {\n    struct stamp when{};\n    struct stamp now() const { return when; }\n    void f();\n};\n\
            class lower_export Lowered {\npublic:\n    void g();\n};\n";
        let (t, cc) = fixture_with(header, outside.path());
        let report = run(t.path(), &cc, &BTreeSet::new()).unwrap();
        let names: Vec<String> = report
            .missing
            .iter()
            .map(|m| format!("{}::{}", m.class, m.method))
            .collect();
        assert_eq!(names, vec!["Holder::f", "Holder::now", "Lowered::g"]);
        // `*` names a class; a variable the scan first read as one is not.
        let exempt = BTreeSet::from([("ns::when".to_owned(), "*".to_owned())]);
        let report = run(t.path(), &cc, &exempt).unwrap();
        assert_eq!(report.stale, vec![("ns::when".to_owned(), "*".to_owned())]);

        let hidden = "#include \"stamp.h\"\n#if 0\nstruct stamp gone{};\n#endif\nstruct Here { void g(); };\n";
        let (t, cc) = fixture_with(hidden, outside.path());
        let error = run(t.path(), &cc, &BTreeSet::new()).unwrap_err();
        assert!(
            error.contains("clang printed no definition of gone"),
            "{error}"
        );
    }
}
