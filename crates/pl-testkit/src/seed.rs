// SPDX-License-Identifier: AGPL-3.0-or-later
//! The seeding client: the only code in the repository that writes to a sync server (index
//! Global Constraints). It exists to put synthetic fixture libraries into a throwaway
//! [`FakeCloud`]; every request is checked by the refusal rule (`guard`) first.

mod guard;

use base64::Engine as _;
use futures_util::{StreamExt, TryStreamExt, stream};
use pl_format::fixtures::{self, FixtureDoc};
use pl_format::ids::{DocId, Hash};
use pl_format::index::{Index, Schema, crc32c_header};
use url::Url;
use uuid::Uuid;

use crate::cloud::{
    FakeCloud, INDEX_BODY, SMALL_BODY, TestUser, TestkitError, our_ports, read_body,
};

const FILES: &str = "sync/v3/files/";

/// A paired seeding client for one user of one [`FakeCloud`].
pub struct SeedClient {
    http: reqwest::Client,
    base: Url,
    user_token: String,
}

impl SeedClient {
    /// Pairs as `device_id` (mints a code, registers the device, fetches a user token).
    pub async fn pair(
        cloud: &FakeCloud,
        user: &TestUser,
        device_id: Uuid,
    ) -> Result<SeedClient, TestkitError> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| TestkitError::Network)?;
        let mut seed = SeedClient {
            http,
            base: cloud.base.clone(),
            user_token: String::new(),
        };
        seed.url("")?;
        let code = cloud.mint_code(user).await?;
        let body = serde_json::to_vec(&serde_json::json!({
            "code": code, "deviceDesc": "desktop-linux", "deviceID": device_id.hyphenated().to_string()
        }))
        .map_err(|_| TestkitError::Format("registration body"))?;
        let device = seed
            .post_text("token/json/2/device/new", "Bearer".to_owned(), Some(body))
            .await?;
        seed.user_token = seed
            .post_text("token/json/2/user/new", format!("Bearer {device}"), None)
            .await?;
        Ok(seed)
    }

    fn url(&self, path: &str) -> Result<Url, TestkitError> {
        let url = self
            .base
            .join(path)
            .map_err(|_| TestkitError::Format("seed URL"))?;
        guard::check_target(&url, &our_ports())?;
        Ok(url)
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.user_token)
    }

    async fn post_text(
        &self,
        path: &str,
        authorization: String,
        json: Option<Vec<u8>>,
    ) -> Result<String, TestkitError> {
        let mut builder = self
            .http
            .post(self.url(path)?.as_str())
            .header("authorization", authorization);
        if let Some(body) = json {
            builder = builder
                .header("content-type", "application/json")
                .body(body);
        }
        let reply = builder.send().await.map_err(|_| TestkitError::Network)?;
        if reply.status().as_u16() != 200 {
            return Err(TestkitError::Http(reply.status().as_u16()));
        }
        let bytes = read_body(reply, SMALL_BODY).await?;
        Ok(String::from_utf8(bytes)
            .map_err(|_| TestkitError::Format("token is not text"))?
            .trim()
            .to_owned())
    }

    async fn put_blob(
        &self,
        hash: Hash,
        rm_filename: String,
        bytes: Vec<u8>,
    ) -> Result<(), TestkitError> {
        let url = self.url(&format!("{FILES}{}", hash.to_hex()))?;
        let reply = self
            .http
            .put(url.as_str())
            .header("authorization", self.bearer())
            .header("rm-filename", rm_filename)
            .header("x-goog-hash", crc32c_header(&bytes))
            .header("content-type", "application/octet-stream")
            .body(bytes)
            .send()
            .await
            .map_err(|_| TestkitError::Network)?;
        match reply.status().as_u16() {
            200..=202 => Ok(()),
            status => Err(TestkitError::Http(status)),
        }
    }

    async fn put_all(&self, jobs: Vec<(Hash, String, Vec<u8>)>) -> Result<(), TestkitError> {
        stream::iter(jobs)
            .map(|(hash, name, bytes)| self.put_blob(hash, name, bytes))
            .buffer_unordered(16)
            .try_collect::<Vec<()>>()
            .await
            .map(|_| ())
    }

    async fn get_bytes(
        &self,
        path: &str,
        rm_filename: Option<&str>,
        cap: usize,
    ) -> Result<Vec<u8>, TestkitError> {
        let mut builder = self
            .http
            .get(self.url(path)?.as_str())
            .header("authorization", self.bearer());
        if let Some(name) = rm_filename {
            builder = builder.header("rm-filename", name);
        }
        let reply = builder.send().await.map_err(|_| TestkitError::Network)?;
        if reply.status().as_u16() != 200 {
            return Err(TestkitError::Http(reply.status().as_u16()));
        }
        read_body(reply, cap).await
    }

    async fn root(&self) -> Result<(Option<Hash>, i64), TestkitError> {
        let bytes = self.get_bytes("sync/v4/root", None, SMALL_BODY).await?;
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| TestkitError::Format("root JSON"))?;
        let generation = value
            .get("generation")
            .and_then(serde_json::Value::as_i64)
            .ok_or(TestkitError::Format("root generation"))?;
        let hash = match value.get("hash").and_then(serde_json::Value::as_str) {
            None | Some("") => None,
            Some(text) => {
                Some(Hash::from_hex(text).map_err(|_| TestkitError::Format("root hash"))?)
            }
        };
        Ok((hash, generation))
    }

    async fn cas_root(
        &self,
        hash: &Hash,
        generation: i64,
        broadcast: bool,
    ) -> Result<i64, TestkitError> {
        let body = serde_json::to_vec(&serde_json::json!({"broadcast": broadcast, "generation": generation, "hash": hash.to_hex()}))
            .map_err(|_| TestkitError::Format("root body"))?;
        let reply = self
            .http
            .put(self.url("sync/v3/root")?.as_str())
            .header("authorization", self.bearer())
            .header("content-type", "application/json")
            .header("rm-filename", "roothash")
            .body(body)
            .send()
            .await
            .map_err(|_| TestkitError::Network)?;
        if reply.status().as_u16() != 200 {
            return Err(TestkitError::Http(reply.status().as_u16()));
        }
        let bytes = read_body(reply, SMALL_BODY).await?;
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| TestkitError::Format("root reply"))?;
        if value.get("hash").and_then(serde_json::Value::as_str) != Some(hash.to_hex().as_str()) {
            return Err(TestkitError::Format(
                "the server echoed a different root hash",
            ));
        }
        value
            .get("generation")
            .and_then(serde_json::Value::as_i64)
            .ok_or(TestkitError::Format("root reply generation"))
    }

    /// Uploads `docs` as the whole tree (R2 §4.4 order) and points the root at it. Returns the root hash.
    pub async fn upload_library(
        &self,
        docs: &[FixtureDoc],
        schema: Schema,
    ) -> Result<Hash, TestkitError> {
        let leaves = docs
            .iter()
            .flat_map(|doc| {
                doc.files
                    .iter()
                    .map(|(name, bytes)| (Hash::of(bytes), name.clone(), bytes.clone()))
            })
            .collect();
        self.put_all(leaves).await?;
        let mut entries = Vec::with_capacity(docs.len());
        let mut indexes = Vec::with_capacity(docs.len());
        for doc in docs {
            let (hash, bytes) = fixtures::doc_index(doc, schema);
            entries.push(entry_of(doc, hash));
            indexes.push((hash, format!("{}.docSchema", doc.id.0.hyphenated()), bytes));
        }
        self.put_all(indexes).await?;
        let (root_hash, root_bytes) = fixtures::root_index(&entries, schema);
        self.put_blob(root_hash, "root.docSchema".to_owned(), root_bytes)
            .await?;
        let (_, generation) = self.root().await?;
        self.cas_root(&root_hash, generation, false).await?;
        Ok(root_hash)
    }

    /// Changes `doc`'s `.metadata` (name gains " touched", lastModified + 1 s), replaces its root
    /// line and commits with `broadcast: true`. Returns the new root hash.
    pub async fn touch_doc(&self, doc: &FixtureDoc) -> Result<Hash, TestkitError> {
        let touched = touched_copy(doc)?;
        let leaves = touched
            .files
            .iter()
            .map(|(name, bytes)| (Hash::of(bytes), name.clone(), bytes.clone()))
            .collect();
        self.put_all(leaves).await?;
        let (Some(current), generation) = self.root().await? else {
            return Err(TestkitError::Refused("touch_doc needs a seeded root"));
        };
        let root_bytes = self
            .get_bytes(
                &format!("{FILES}{}", current.to_hex()),
                Some("root.docSchema"),
                INDEX_BODY,
            )
            .await?;
        let index = Index::parse(&root_bytes).map_err(|_| TestkitError::Format("root index"))?;
        let schema = index.schema();
        let (doc_hash, doc_bytes) = fixtures::doc_index(&touched, schema);
        self.put_blob(
            doc_hash,
            format!("{}.docSchema", doc.id.0.hyphenated()),
            doc_bytes,
        )
        .await?;
        let mut entries = Vec::with_capacity(index.lines().len());
        let mut found = false;
        for line in index.lines() {
            let id = DocId(
                Uuid::parse_str(&line.name).map_err(|_| TestkitError::Format("root line name"))?,
            );
            if id == doc.id {
                found = true;
                entries.push(entry_of(&touched, doc_hash));
            } else {
                entries.push((id, line.hash, line.subfiles, line.size));
            }
        }
        if !found {
            return Err(TestkitError::Refused(
                "touch_doc: the document is not in the root",
            ));
        }
        let (root_hash, new_root) = fixtures::root_index(&entries, schema);
        self.put_blob(root_hash, "root.docSchema".to_owned(), new_root)
            .await?;
        self.cas_root(&root_hash, generation, true).await?;
        Ok(root_hash)
    }

    /// rmfakecloud's server-side "simple upload" (`POST /doc/v2/files`, R2 §4.5): the server
    /// itself writes the tree, with its own index writer (used for the HASH_SCHEMA_VERSION=4 quirk).
    pub async fn simple_upload(&self, file_name: &str, pdf: &[u8]) -> Result<(), TestkitError> {
        let meta = serde_json::to_vec(&serde_json::json!({"file_name": file_name}))
            .map_err(|_| TestkitError::Format("rm-meta"))?;
        let reply = self
            .http
            .post(self.url("doc/v2/files")?.as_str())
            .header("authorization", self.bearer())
            .header("content-type", "application/pdf")
            .header(
                "rm-meta",
                base64::engine::general_purpose::STANDARD.encode(meta),
            )
            .body(pdf.to_vec())
            .send()
            .await
            .map_err(|_| TestkitError::Network)?;
        match reply.status().as_u16() {
            200 => Ok(()),
            status => Err(TestkitError::Http(status)),
        }
    }
}

fn entry_of(doc: &FixtureDoc, index_hash: Hash) -> (DocId, Hash, u32, u64) {
    let files = u32::try_from(doc.files.len()).unwrap_or(u32::MAX);
    let size = doc.files.iter().map(|(_, bytes)| bytes.len() as u64).sum();
    (doc.id, index_hash, files, size)
}

fn touched_copy(doc: &FixtureDoc) -> Result<FixtureDoc, TestkitError> {
    let mut out = doc.clone();
    let wanted = format!("{}.metadata", doc.id.0.hyphenated());
    let entry = out
        .files
        .iter_mut()
        .find(|(name, _)| *name == wanted)
        .ok_or(TestkitError::Refused("touch_doc: no .metadata"))?;
    let mut value: serde_json::Value =
        serde_json::from_slice(&entry.1).map_err(|_| TestkitError::Format("fixture metadata"))?;
    let object = value
        .as_object_mut()
        .ok_or(TestkitError::Format("fixture metadata"))?;
    let name = object
        .get("visibleName")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let modified = object
        .get("lastModified")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    object.insert(
        "visibleName".to_owned(),
        serde_json::Value::from(format!("{name} touched")),
    );
    object.insert(
        "lastModified".to_owned(),
        serde_json::Value::from((modified + 1000).to_string()),
    );
    entry.1 = serde_json::to_vec(&value).map_err(|_| TestkitError::Format("fixture metadata"))?;
    Ok(out)
}
