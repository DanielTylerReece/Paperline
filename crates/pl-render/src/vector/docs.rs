// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source documents for the CPU render path, cached per thread: a thumbnail run over a long PDF
//! opens it once. Task C10a.
//!
//! MuPDF objects never leave the thread that made them (index, "MuPDF threading"), so the cache
//! is a `thread_local!` of at most [`CACHE_SIZE`] documents on MuPDF's shared default context,
//! keyed by path, modification time and length (a rewritten file is opened again). Documents that
//! needed a password are never cached: each call authenticates again with the password it is
//! given, so a cached unlocked document can never stand in for a missing password.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use mupdf::Document;

use crate::error::RenderError;

/// Documents kept open per thread.
const CACHE_SIZE: usize = 4;

/// What identifies one version of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    path: PathBuf,
    modified: SystemTime,
    len: u64,
}

/// Most recently used last.
struct Cache(Vec<(Key, Document)>);

impl Drop for Cache {
    /// Thread-locals are destroyed in reverse order of first use, and [`open`] touches MuPDF's
    /// own thread-local context before this cache, so the context still exists here. Should that
    /// order ever not hold, dropping a document would panic inside MuPDF's accessor; the panic is
    /// caught and the document leaked (the thread is exiting) instead of aborting the process.
    fn drop(&mut self) {
        for entry in self.0.drain(..) {
            let _ = catch_unwind(AssertUnwindSafe(move || drop(entry)));
        }
    }
}

thread_local! {
    static DOCS: RefCell<Cache> = const { RefCell::new(Cache(Vec::new())) };
}

/// `path` opened on this thread (MuPDF's shared context): this thread's cached copy while the
/// file is unchanged, else freshly opened and, if it needs no password, cached (at most four, the
/// least recently used dropped first). Never call it on the GUI thread.
///
/// # Errors
///
/// [`RenderError::Password`] when the document needs a password and `password` is `None` or wrong;
/// `Io` when the file cannot be read; `MuPdf` when it does not open (the message may contain the
/// path: log it by kind only).
pub(crate) fn open(path: &Path, password: Option<&str>) -> Result<Document, RenderError> {
    // This thread's MuPDF context before the cache (see `Cache::drop`).
    let _ = mupdf::Colorspace::device_rgb();
    let meta = std::fs::metadata(path)?;
    let key = meta.modified().ok().map(|modified| Key {
        path: path.to_path_buf(),
        modified,
        len: meta.len(),
    });
    if let Some(key) = &key
        && let Some(doc) = cached(key)
    {
        return Ok(doc);
    }
    let mut doc = Document::open(path)?;
    if doc.needs_password()? {
        let unlocked = password.is_some_and(|p| doc.authenticate(p).unwrap_or(false));
        return if unlocked {
            Ok(doc)
        } else {
            Err(RenderError::Password)
        };
    }
    if let Some(key) = key {
        let kept = doc.clone();
        let _ = DOCS.try_with(|c| {
            let mut c = c.borrow_mut();
            c.0.retain(|(k, _)| k.path != key.path);
            c.0.push((key, kept));
            if c.0.len() > CACHE_SIZE {
                c.0.remove(0);
            }
        });
    }
    Ok(doc)
}

/// This thread's copy of the file version `key` (a new reference), moved to most recent; an
/// entry for the same path with another version is dropped.
fn cached(key: &Key) -> Option<Document> {
    DOCS.try_with(|c| {
        let mut c = c.borrow_mut();
        let i = c.0.iter().position(|(k, _)| k.path == key.path)?;
        let entry = c.0.remove(i);
        if entry.0 != *key {
            return None;
        }
        let doc = entry.1.clone();
        c.0.push(entry);
        Some(doc)
    })
    .ok()
    .flatten()
}

/// Paths cached on this thread, least recently used first (tests).
#[cfg(test)]
fn cached_paths() -> Vec<PathBuf> {
    DOCS.with(|c| c.borrow().0.iter().map(|(k, _)| k.path.clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_cached_per_thread_up_to_four_and_reopened_when_changed() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..5)
            .map(|i| {
                let p = dir.path().join(format!("{i}.pdf"));
                std::fs::write(&p, pl_testkit::pdf::text_pdf(1, 200.0, 300.0, i)).unwrap();
                p
            })
            .collect();
        for p in &paths {
            open(p, None).unwrap();
        }
        assert_eq!(
            cached_paths(),
            paths[1..].to_vec(),
            "the oldest of five dropped"
        );
        open(&paths[1], None).unwrap();
        assert_eq!(
            cached_paths().last(),
            Some(&paths[1]),
            "a hit is most recent"
        );
        // A rewritten file (another length) is opened again: two pages now.
        std::fs::write(&paths[1], pl_testkit::pdf::text_pdf(2, 200.0, 300.0, 9)).unwrap();
        assert_eq!(open(&paths[1], None).unwrap().page_count().unwrap(), 2);
        // Another thread has its own cache.
        let other = paths[2].clone();
        std::thread::spawn(move || {
            assert!(cached_paths().is_empty());
            open(&other, None).unwrap();
            assert_eq!(cached_paths(), vec![other]);
        })
        .join()
        .unwrap();
        assert!(matches!(
            open(&dir.path().join("missing.pdf"), None),
            Err(RenderError::Io(_))
        ));
    }

    #[test]
    fn an_encrypted_document_needs_its_password_every_time_and_is_never_cached() {
        // A pool started and dropped first: its start builds MuPDF's AES tables once (G15), ahead
        // of this thread's AES use (G47).
        drop(crate::pool::RenderPool::new(
            1,
            0,
            crossbeam_channel::bounded(1).0,
        ));
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("locked.pdf");
        std::fs::write(&p, pl_testkit::pdf::encrypted_pdf("synthetic-pass", 1)).unwrap();
        assert!(matches!(open(&p, None), Err(RenderError::Password)));
        assert!(matches!(
            open(&p, Some("wrong")),
            Err(RenderError::Password)
        ));
        assert!(matches!(
            open(&p, Some("bad\0pass")),
            Err(RenderError::Password)
        ));
        assert_eq!(
            open(&p, Some("synthetic-pass"))
                .unwrap()
                .page_count()
                .unwrap(),
            2
        );
        assert!(cached_paths().is_empty(), "never cached");
        assert!(
            matches!(open(&p, None), Err(RenderError::Password)),
            "and asked again"
        );
    }
}
