// SPDX-License-Identifier: AGPL-3.0-or-later
//! FakeCloud and SeedClient against the pinned container (Task B1). Ignored by default; run with
//! scripts/protocol-tests.sh (PAPERLINE_PROTOCOL=1).

use pl_format::fixtures::{LibraryShape, PayloadKind, library};
use pl_format::index::Schema;
use pl_testkit::cloud::{FakeCloud, require_protocol_env};
use pl_testkit::seed::SeedClient;

const SEED_DEVICE: uuid::Uuid = uuid::uuid!("33333333-0000-4000-8000-000000000001");
/// A minimal synthetic PDF for rmfakecloud's server-side upload (it does not render it).
const MINIMAL_PDF: &[u8] = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n";

fn placeholder(kind: PayloadKind, seed: u64, pages: u32) -> Vec<u8> {
    format!("%PDF-1.7\n% synthetic placeholder {kind:?} {seed} {pages}\n").into_bytes()
}

fn small_library() -> Vec<pl_format::fixtures::FixtureDoc> {
    library(
        7,
        &LibraryShape {
            notebooks: 2,
            pdfs: 1,
            epubs: 1,
            folders: 1,
        },
        &placeholder,
    )
}

/// Test client: never through a proxy the environment names (reqwest honours `HTTP_PROXY` even for loopback).
fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

async fn device_token(cloud: &FakeCloud, user: &pl_testkit::cloud::TestUser) -> String {
    let code = cloud.mint_code(user).await.unwrap();
    let body = serde_json::json!({"code": code, "deviceDesc": "desktop-linux", "deviceID": SEED_DEVICE.to_string()});
    let reply = client()
        .post(cloud.base.join("token/json/2/device/new").unwrap())
        .header("authorization", "Bearer")
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&body).unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status().as_u16(), 200);
    String::from_utf8(reply.bytes().await.unwrap().to_vec()).unwrap()
}

async fn user_new_status(cloud: &FakeCloud, device: &str) -> u16 {
    client()
        .post(cloud.base.join("token/json/2/user/new").unwrap())
        .header("authorization", format!("Bearer {device}"))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn start_serves_health_on_loopback_only() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    assert_eq!(cloud.base.host_str(), Some("127.0.0.1"));
    let body = client()
        .get(cloud.base.join("health").unwrap())
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert!(
        body.starts_with(b"Working"),
        "{:?}",
        String::from_utf8_lossy(&body)
    );
    cloud.stop().await;
}

#[tokio::test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn users_get_fresh_one_time_codes() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plcodes", true).await.unwrap();
    let first = cloud.mint_code(&user).await.unwrap();
    let second = cloud.mint_code(&user).await.unwrap();
    for code in [&first, &second] {
        assert!(code.len() == 8 && code.bytes().all(|b| b.is_ascii_lowercase()));
    }
    assert_ne!(first, second);
    assert!(
        cloud.add_user("bad-name", true).await.is_err(),
        "names with '-' are refused (rmfakecloud strips them)"
    );
    let log = cloud.server_log().await.unwrap();
    assert!(
        log.contains("[GIN]") && log.contains("/ui/api/newcode"),
        "the server log records the requests (CA34)"
    );
    cloud.stop().await;
}

#[tokio::test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn seeding_writes_exactly_one_history_line() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plseed", true).await.unwrap();
    assert!(cloud.root_history(&user).is_empty());
    let seed = SeedClient::pair(&cloud, &user, SEED_DEVICE).await.unwrap();
    let root = seed
        .upload_library(&small_library(), Schema::V3)
        .await
        .unwrap();
    let history = cloud.root_history(&user);
    assert_eq!(
        history.len(),
        86,
        "one line: 20-char RFC 3339 time, space, 64 hex, newline (R2 §3.1)"
    );
    assert!(String::from_utf8(history).unwrap().contains(&root.to_hex()));
    cloud.stop().await;
}

#[tokio::test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn touch_doc_writes_a_second_generation() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("pltouch", true).await.unwrap();
    let seed = SeedClient::pair(&cloud, &user, SEED_DEVICE).await.unwrap();
    let docs = small_library();
    let first = seed.upload_library(&docs, Schema::V4).await.unwrap();
    let second = seed.touch_doc(&docs[0]).await.unwrap();
    assert_ne!(first, second);
    assert_eq!(cloud.root_history(&user).len(), 172);
    cloud.stop().await;
}

#[tokio::test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn restart_keeps_tokens_with_the_same_secret_and_kills_them_with_a_new_one() {
    require_protocol_env();
    let mut cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plrestart", true).await.unwrap();
    let device = device_token(&cloud, &user).await;
    let base = cloud.base.clone();
    cloud.restart(false).await.unwrap();
    assert_eq!(cloud.base, base, "the port survives a restart");
    assert_eq!(user_new_status(&cloud, &device).await, 200);
    cloud.restart(true).await.unwrap();
    assert_eq!(user_new_status(&cloud, &device).await, 401);
    cloud.stop().await;
}

#[tokio::test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn stop_removes_the_container() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let health = cloud.base.join("health").unwrap();
    cloud.stop().await;
    assert!(client().get(health).send().await.is_err());
}

#[tokio::test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn server_side_upload_with_hash_schema_4_writes_a_root() {
    require_protocol_env();
    let cloud = FakeCloud::start_with_env(&[("HASH_SCHEMA_VERSION", "4")])
        .await
        .unwrap();
    let user = cloud.add_user("plquirk", true).await.unwrap();
    let seed = SeedClient::pair(&cloud, &user, SEED_DEVICE).await.unwrap();
    seed.simple_upload("Quirk", MINIMAL_PDF).await.unwrap();
    assert_eq!(
        cloud.root_history(&user).len(),
        86,
        "the server wrote the root itself"
    );
    cloud.stop().await;
}
