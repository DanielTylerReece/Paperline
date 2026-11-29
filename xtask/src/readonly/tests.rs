// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests of `cargo xtask readonly-gate` on throwaway workspaces.

use super::*;
use std::fs;
use std::path::Path;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A clean workspace: pl-sync with reqwest in http.rs, pl-store without, pl-testkit, and xtask
/// (a member outside `crates/`). Every member is a real package, so `cargo metadata` reads it.
fn clean() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    write(
        r,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/pl-sync\", \"crates/pl-store\", \"crates/pl-testkit\", \"xtask\"]\n",
    );
    write(
        r,
        "crates/pl-sync/Cargo.toml",
        "[package]\nname = \"pl-sync\"\n[dependencies]\nreqwest = \"1\"\n[dev-dependencies]\npl-testkit = { path = \"../pl-testkit\" }\n",
    );
    write(
        r,
        "crates/pl-sync/src/lib.rs",
        "pub mod auth;\npub mod http;\n",
    );
    write(
        r,
        "crates/pl-sync/src/http.rs",
        "use reqwest::Client;\npub struct Http { client: Client }\nimpl Http { pub fn fetch(&self) { let _ = self.client.get(\"u\"); let _ = self.client.post(\"u\"); } }\n",
    );
    write(
        r,
        "crates/pl-sync/src/auth.rs",
        "pub fn unpair(s: &dyn Store) { s.delete(); }\n",
    );
    write(
        r,
        "crates/pl-store/Cargo.toml",
        "[package]\nname = \"pl-store\"\n[dependencies]\n",
    );
    write(
        r,
        "crates/pl-store/src/lib.rs",
        "pub fn put_verified() {}\n// reqwest and \"PUT\" in a comment are fine\n",
    );
    write(
        r,
        "crates/pl-testkit/Cargo.toml",
        "[package]\nname = \"pl-testkit\"\n[dependencies]\nreqwest = \"1\"\n",
    );
    write(
        r,
        "crates/pl-testkit/src/lib.rs",
        "pub fn seed(c: &reqwest::Client) { let _ = c.put(\"u\"); let _ = reqwest::Method::PUT; }\n",
    );
    write(r, "xtask/Cargo.toml", "[package]\nname = \"xtask\"\n");
    write(r, "xtask/src/main.rs", "fn main() {}\n");
    dir
}

fn rules(root: &Path) -> Vec<(String, &'static str)> {
    run(root)
        .unwrap()
        .into_iter()
        .map(|f| (f.file, f.rule))
        .collect()
}

const HTTP: &str = "crates/pl-sync/src/http.rs";

/// `rules` for a clean tree whose `http.rs` is `source`.
fn http_rules(source: &str) -> Vec<(String, &'static str)> {
    let dir = clean();
    write(dir.path(), HTTP, source);
    rules(dir.path())
}

fn http_escape() -> Vec<(String, &'static str)> {
    vec![(HTTP.to_owned(), "http-escape")]
}

#[test]
fn a_clean_tree_has_no_findings() {
    assert_eq!(rules(clean().path()), vec![]);
}

#[test]
fn reqwest_outside_http_rs_is_found() {
    let dir = clean();
    write(
        dir.path(),
        "crates/pl-sync/src/mirror.rs",
        "fn f() { let _ = reqwest::Client::new(); }\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![("crates/pl-sync/src/mirror.rs".to_owned(), "reqwest-file")]
    );
}

#[test]
fn reqwest_in_a_test_or_bench_of_a_product_crate_is_found() {
    let dir = clean();
    write(
        dir.path(),
        "crates/pl-store/tests/t.rs",
        "use reqwest as r;\n",
    );
    write(
        dir.path(),
        "crates/pl-store/benches/b.rs",
        "use reqwest as r;\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![
            ("crates/pl-store/benches/b.rs".to_owned(), "reqwest-file"),
            ("crates/pl-store/tests/t.rs".to_owned(), "reqwest-file"),
        ]
    );
}

#[test]
fn reqwest_in_another_product_manifest_is_found() {
    let dir = clean();
    write(
        dir.path(),
        "crates/pl-store/Cargo.toml",
        "[package]\nname = \"pl-store\"\n[dev-dependencies]\nreqwest = \"1\"\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![("crates/pl-store/Cargo.toml".to_owned(), "reqwest-manifest")]
    );
}

#[test]
fn another_http_client_is_found_in_any_dependency_table() {
    let dir = clean();
    write(
        dir.path(),
        "crates/pl-store/Cargo.toml",
        "[package]\nname = \"pl-store\"\n[target.'cfg(unix)'.dependencies]\nureq = \"3\"\n[build-dependencies]\nhyper = \"1\"\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![
            ("crates/pl-store/Cargo.toml".to_owned(), "http-client"),
            ("crates/pl-store/Cargo.toml".to_owned(), "http-client"),
        ]
    );
}

#[test]
fn write_verbs_are_found_as_paths_and_as_exact_string_literals() {
    let dir = clean();
    write(
        dir.path(),
        "crates/pl-store/src/a.rs",
        "fn f() { let _ = http::Method::PUT; }\n",
    );
    write(
        dir.path(),
        "crates/pl-store/src/b.rs",
        "const V: &str = \"DELETE\";\nconst OK: &str = \"DELETE FROM docs\";\n",
    );
    write(
        dir.path(),
        "crates/pl-store/src/c.rs",
        "fn f() { let _ = Method :: PATCH; let _ = Method::GET; }\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![
            ("crates/pl-store/src/a.rs".to_owned(), "write-verb"),
            ("crates/pl-store/src/b.rs".to_owned(), "write-verb"),
            ("crates/pl-store/src/c.rs".to_owned(), "write-verb"),
        ]
    );
}

#[test]
fn the_http_file_may_not_name_a_write_verb_or_a_generic_request() {
    for bad in [
        "c.put(\"u\")",
        "c.delete(\"u\")",
        "c.patch(\"u\")",
        "c.request(m, \"u\")",
        "c.execute(r)",
        "reqwest::Method::GET",
    ] {
        let found = http_rules(&format!(
            "use reqwest::Client;\nfn f(c: &Client) {{ let _ = {bad}; }}\n"
        ));
        assert!(
            found.contains(&(HTTP.to_owned(), "http-surface")),
            "{bad}: {found:?}"
        );
    }
}

#[test]
fn testkit_outside_dev_dependencies_is_found_everywhere_but_in_testkit() {
    let dir = clean();
    write(
        dir.path(),
        "crates/pl-store/Cargo.toml",
        "[package]\nname = \"pl-store\"\n[dependencies]\npl-testkit = { path = \"../pl-testkit\" }\n",
    );
    write(
        dir.path(),
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\n[build-dependencies]\npl-testkit = { path = \"../crates/pl-testkit\" }\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![
            ("crates/pl-store/Cargo.toml".to_owned(), "testkit-dep"),
            ("xtask/Cargo.toml".to_owned(), "testkit-dep"),
        ]
    );
}

#[test]
fn a_file_that_does_not_tokenise_is_an_error_not_a_pass() {
    let dir = clean();
    write(dir.path(), "crates/pl-store/src/bad.rs", "fn f( {\n");
    assert!(
        run(dir.path())
            .unwrap_err()
            .contains("crates/pl-store/src/bad.rs")
    );
}

// --- Fix round 1: a reqwest value must not leave the http family (http.rs and http/**) ---

#[test]
fn escape_a_pub_crate_field_holding_a_client() {
    // The review's reproduction: mirror.rs sends a PUT through the field, naming no banned token.
    let dir = clean();
    write(
        dir.path(),
        HTTP,
        "pub struct HttpTransport {\n    pub(crate) client: reqwest::Client,\n}\n",
    );
    write(
        dir.path(),
        "crates/pl-sync/src/mirror.rs",
        "pub async fn f(t: &crate::http::HttpTransport, url: &str) { let _ = t.client.put(url).body(\"x\").send().await; }\n",
    );
    assert_eq!(rules(dir.path()), http_escape());
}

#[test]
fn escape_a_pub_crate_use_of_reqwest() {
    for source in [
        "pub(crate) use reqwest::Client;\n",
        "pub use reqwest::{Client as C};\n",
        "pub(super) use ::reqwest::Client;\n",
        "pub(crate) use reqwest;\n",
    ] {
        assert_eq!(http_rules(source), http_escape(), "{source}");
    }
}

#[test]
fn escape_a_getter_returning_a_reqwest_type() {
    for source in [
        "pub struct Http { client: reqwest::Client }\nimpl Http { pub(crate) fn client(&self) -> &reqwest::Client { &self.client } }\n",
        "pub(crate) fn make() -> reqwest::Client { reqwest::Client::new() }\n",
        "pub struct Http { client: reqwest::Client }\nimpl Http { pub fn with<R>(&self, f: impl FnOnce(&reqwest::Client) -> R) -> R { f(&self.client) } }\n",
    ] {
        assert_eq!(http_rules(source), http_escape(), "{source}");
    }
}

#[test]
fn escape_a_deref_impl_to_a_reqwest_type() {
    let source = "pub struct Http { client: reqwest::Client }\nimpl std::ops::Deref for Http {\n    type Target = reqwest::Client;\n    fn deref(&self) -> &reqwest::Client { &self.client }\n}\n";
    assert_eq!(http_rules(source), http_escape());
}

#[test]
fn escape_a_trait_impl_inside_a_function_body() {
    // An impl applies crate-wide wherever it is written.
    let source = "pub struct Http { client: reqwest::Client }\nfn hidden() {\n    impl AsRef<reqwest::Client> for Http { fn as_ref(&self) -> &reqwest::Client { &self.client } }\n}\n";
    assert_eq!(http_rules(source), http_escape());
}

#[test]
fn escape_a_child_module_of_http_is_held_to_the_http_surface() {
    let dir = clean();
    write(
        dir.path(),
        HTTP,
        "mod raw;\npub struct Http { client: reqwest::Client }\n",
    );
    write(
        dir.path(),
        "crates/pl-sync/src/http/raw.rs",
        "pub(crate) fn send(h: &super::Http, u: &str) { let _ = h.client.put(u); }\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![("crates/pl-sync/src/http/raw.rs".to_owned(), "http-surface")]
    );
}

#[test]
fn escape_a_child_module_handing_out_a_reqwest_name_of_its_parent() {
    let dir = clean();
    write(
        dir.path(),
        HTTP,
        "mod raw;\nuse reqwest::Client;\npub struct Http { client: Client }\n",
    );
    write(
        dir.path(),
        "crates/pl-sync/src/http/raw.rs",
        "pub(crate) fn client(h: &super::Http) -> &super::Client { &h.client }\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![("crates/pl-sync/src/http/raw.rs".to_owned(), "http-escape")]
    );
}

#[test]
fn escape_through_an_imported_or_aliased_reqwest_name() {
    for source in [
        "use reqwest::Client;\npub struct Http { pub(crate) client: Client }\n",
        "use reqwest::Client as Rq;\npub(crate) static C: std::sync::LazyLock<Rq> = std::sync::LazyLock::new(Rq::new);\n",
        "use reqwest::Client;\ntype Alias = Client;\ntype Again = Alias;\npub(crate) fn make() -> Again { Again::new() }\n",
        "extern crate reqwest as rq;\npub(crate) type C = rq::Client;\n",
        "use reqwest::Client;\npub enum Holder { One(Client) }\n",
        "use reqwest::Client;\npub(crate) struct Tuple(pub(crate) Client);\n",
    ] {
        assert_eq!(http_rules(source), http_escape(), "{source}");
    }
}

#[test]
fn escape_a_glob_import_from_reqwest() {
    // Names a glob brings in cannot be tracked, so the glob itself is refused, even if private.
    for source in [
        "use reqwest::*;\npub struct Http { pub(crate) c: Client }\n",
        "use reqwest::header::*;\n",
    ] {
        assert!(
            http_rules(source).contains(&(HTTP.to_owned(), "http-escape")),
            "{source}"
        );
    }
}

#[test]
fn escape_a_trait_macro_or_derive_that_names_reqwest() {
    for source in [
        "pub(crate) trait HasClient { fn client(&self) -> &reqwest::Client; }\n",
        "#[macro_export]\nmacro_rules! client { () => { reqwest::Client::new() } }\n",
        "macro_rules! client { () => { reqwest::Client::new() } }\npub(crate) use client;\n",
        "macro_rules! make { () => { pub struct Leak(pub reqwest::Client); } }\nmake!();\n",
        "some_crate::expose! { pub struct Leak(pub reqwest::Client); }\n",
        "#[derive(derive_more::Deref)]\npub struct Http { client: reqwest::Client }\n",
    ] {
        assert!(
            http_rules(source).contains(&(HTTP.to_owned(), "http-escape")),
            "{source}"
        );
    }
}

#[test]
fn private_reqwest_use_and_from_reqwest_error_are_allowed() {
    // The shape Task B2 plans: reqwest only in private fields, private helpers and private uses.
    let source = r#"
mod tls;
use reqwest::header::{AUTHORIZATION, HeaderValue};
use reqwest::Error as RqError;
use url::Url;
pub(crate) const MAX: u64 = 64;
#[derive(Clone)]
pub struct Http { client: reqwest::Client, timeout: std::time::Duration }
pub struct HttpBody { inner: reqwest::Response, status: u16 }
pub(crate) type WsStream = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;
fn add_headers(b: reqwest::RequestBuilder, value: HeaderValue) -> reqwest::RequestBuilder { b.header(AUTHORIZATION, value) }
impl Http {
    pub fn new() -> Result<Http, crate::error::SyncError> {
        let client = reqwest::Client::builder().build().map_err(|_| crate::error::SyncError::Tls)?;
        Ok(Http { client, timeout: std::time::Duration::from_secs(1) })
    }
    async fn send(&self, b: reqwest::RequestBuilder) -> Result<reqwest::Response, RqError> { b.send().await }
    pub async fn get(&self, url: &Url) -> Result<u16, crate::error::SyncError> {
        let reply = self.send(self.client.get(url.clone())).await.map_err(|_| crate::error::SyncError::Tls)?;
        Ok(reply.status().as_u16())
    }
}
impl HttpBody { pub(crate) fn status(&self) -> u16 { self.status } }
impl From<reqwest::Error> for crate::error::SyncError { fn from(_: reqwest::Error) -> Self { crate::error::SyncError::Tls } }
impl From<RqError> for crate::error::Other { fn from(_: RqError) -> Self { crate::error::Other } }
"#;
    let dir = clean();
    write(dir.path(), HTTP, source);
    write(
        dir.path(),
        "crates/pl-sync/src/http/tls.rs",
        "//! rustls for HTTPS (reqwest) and the websocket.\npub(super) fn fingerprint(der: &[u8]) -> String { format!(\"{}\", der.len()) }\n",
    );
    assert_eq!(rules(dir.path()), vec![]);
}

#[test]
fn a_file_of_the_http_family_that_does_not_parse_is_an_error() {
    let dir = clean();
    write(
        dir.path(),
        "crates/pl-sync/src/http/raw.rs",
        "pub struct ;\n",
    );
    let error = run(dir.path()).unwrap_err();
    assert!(error.contains("crates/pl-sync/src/http/raw.rs"), "{error}");
}

// --- Fix round 1: manifests through cargo metadata ---

#[test]
fn a_renamed_dependency_is_found_by_its_package_name() {
    let dir = clean();
    write(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/pl-sync\", \"crates/pl-store\", \"crates/pl-testkit\", \"xtask\"]\n[workspace.dependencies]\nhttpc = { package = \"ureq\", version = \"3\" }\n",
    );
    write(
        dir.path(),
        "crates/pl-store/Cargo.toml",
        "[package]\nname = \"pl-store\"\n[dependencies]\nweb = { package = \"reqwest\", version = \"1\" }\ntk = { package = \"pl-testkit\", path = \"../pl-testkit\" }\nhttpc.workspace = true\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![
            ("crates/pl-store/Cargo.toml".to_owned(), "http-client"),
            ("crates/pl-store/Cargo.toml".to_owned(), "reqwest-manifest"),
            ("crates/pl-store/Cargo.toml".to_owned(), "testkit-dep"),
        ]
    );
}

#[test]
fn a_member_outside_crates_is_checked_for_testkit() {
    let dir = clean();
    write(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/pl-sync\", \"crates/pl-store\", \"crates/pl-testkit\", \"xtask\", \"tools/gen\"]\n",
    );
    write(
        dir.path(),
        "tools/gen/Cargo.toml",
        "[package]\nname = \"gen\"\n[dependencies]\npl-testkit = { path = \"../../crates/pl-testkit\" }\n",
    );
    write(dir.path(), "tools/gen/src/main.rs", "fn main() {}\n");
    assert_eq!(
        rules(dir.path()),
        vec![("tools/gen/Cargo.toml".to_owned(), "testkit-dep")]
    );
}

#[test]
fn a_crate_under_crates_that_is_not_a_member_is_an_error() {
    let dir = clean();
    write(
        dir.path(),
        "crates/pl-stray/Cargo.toml",
        "[package]\nname = \"pl-stray\"\n[dependencies]\nreqwest = \"1\"\n",
    );
    write(dir.path(), "crates/pl-stray/src/lib.rs", "\n");
    let error = run(dir.path()).unwrap_err();
    assert!(error.contains("crates/pl-stray/Cargo.toml"), "{error}");
}

#[test]
fn only_the_crate_level_target_dir_is_skipped() {
    let dir = clean();
    write(
        dir.path(),
        "crates/pl-store/src/target/mod.rs",
        "use reqwest as r;\n",
    );
    write(
        dir.path(),
        "crates/pl-store/target/debug/build/out.rs",
        "use reqwest as r;\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![(
            "crates/pl-store/src/target/mod.rs".to_owned(),
            "reqwest-file"
        )]
    );
}

// --- Fix round 1: the QML/C++ app has no network client of its own ---

#[test]
fn network_classes_in_the_app_are_found_as_tokens() {
    let dir = clean();
    write(
        dir.path(),
        "app/qml/Main.qml",
        "import QtQuick\nItem { function f() { var x = new XMLHttpRequest(); } }\n",
    );
    write(
        dir.path(),
        "app/src/net.cpp",
        "#include <QNetworkAccessManager>\nvoid f() { QNetworkAccessManager m; }\n",
    );
    write(
        dir.path(),
        "app/src/net.h",
        "// QNetworkAccessManager is not used here.\n/* XMLHttpRequest neither */\nclass QNetworkAccessManagerFactory;\n",
    );
    write(
        dir.path(),
        "app/qml/Other.qml",
        "Item { property string s: \"no // comment\"; property var r: XMLHttpRequest }\n",
    );
    assert_eq!(
        rules(dir.path()),
        vec![
            ("app/qml/Main.qml".to_owned(), "app-network"),
            ("app/qml/Other.qml".to_owned(), "app-network"),
            ("app/src/net.cpp".to_owned(), "app-network"),
        ]
    );
}
