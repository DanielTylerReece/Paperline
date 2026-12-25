-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Paperline catalogue, schema version 1 (spec §5.6). Migration 0 -> 1 runs this file inside one
-- transaction and then sets PRAGMA user_version = 1. Ids are 16-byte UUIDs (RFC byte order),
-- hashes 32-byte digests, times milliseconds since the Unix epoch. The integer codes are defined
-- in catalogue/rows.rs.

-- The root pointer last applied (one row).
CREATE TABLE root (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    hash         BLOB CHECK (hash IS NULL OR length(hash) = 32),
    generation   INTEGER NOT NULL,
    index_schema INTEGER NOT NULL,
    fetched_ms   INTEGER NOT NULL
);

-- One row per distinct root applied, newest 1,000 kept.
CREATE TABLE root_history (
    seq          INTEGER PRIMARY KEY,
    hash         BLOB CHECK (hash IS NULL OR length(hash) = 32),
    generation   INTEGER NOT NULL,
    index_schema INTEGER NOT NULL,
    fetched_ms   INTEGER NOT NULL,
    docs_changed INTEGER NOT NULL,
    docs_removed INTEGER NOT NULL
);

-- Mirror bookkeeping (one row): when the last generation was applied.
CREATE TABLE sync_state (
    id                 INTEGER PRIMARY KEY CHECK (id = 1),
    last_full_sync_ms  INTEGER
);

-- This installation's author identity (spec §7.2 W5), one row, created on first use.
CREATE TABLE install (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    install_id BLOB NOT NULL CHECK (length(install_id) = 16),
    author     BLOB NOT NULL CHECK (length(author) = 16),
    created_ms INTEGER NOT NULL
);

-- Every document, folder and template in the root index.
CREATE TABLE documents (
    id                    BLOB PRIMARY KEY CHECK (length(id) = 16),
    index_hash            BLOB NOT NULL CHECK (length(index_hash) = 32),
    name                  TEXT NOT NULL DEFAULT '',
    parent_kind           INTEGER NOT NULL DEFAULT 0,
    parent_id             BLOB CHECK (parent_id IS NULL OR length(parent_id) = 16),
    kind                  INTEGER NOT NULL DEFAULT 0,
    file_type             INTEGER NOT NULL DEFAULT 3,
    pinned                INTEGER NOT NULL DEFAULT 0,
    deleted               INTEGER NOT NULL DEFAULT 0,
    page_count            INTEGER NOT NULL DEFAULT 0,
    size_bytes            INTEGER NOT NULL DEFAULT 0,
    created_ms            INTEGER,
    modified_ms           INTEGER,
    server_opened_ms      INTEGER,
    server_opened_page    INTEGER,
    server_new            INTEGER NOT NULL DEFAULT 0,  -- the tablet's .metadata "new" flag (DocRow.is_new)
    state                 INTEGER NOT NULL DEFAULT 0,
    state_done            INTEGER NOT NULL DEFAULT 0,
    state_total           INTEGER NOT NULL DEFAULT 0,
    retry_after_ms        INTEGER,                     -- DocRow.retry: when the mirror fetches a DownloadFailed
    retry_delay_ms        INTEGER                      -- document again, and the delay that set it (both or neither)
) WITHOUT ROWID;

-- The files of each document's index (name -> blob).
CREATE TABLE files (
    doc_id BLOB NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    name   TEXT NOT NULL,
    hash   BLOB NOT NULL CHECK (length(hash) = 32),
    size   INTEGER NOT NULL,
    PRIMARY KEY (doc_id, name)
) WITHOUT ROWID;
CREATE INDEX files_by_hash ON files (hash);

-- Live pages in reading order (from .content).
CREATE TABLE pages (
    doc_id   BLOB NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    ord      INTEGER NOT NULL,
    page_id  BLOB NOT NULL CHECK (length(page_id) = 16),
    idx      TEXT NOT NULL,
    template TEXT,
    redir    INTEGER,
    PRIMARY KEY (doc_id, ord)
) WITHOUT ROWID;

-- Document tags (from .content "tags").
CREATE TABLE doc_tags (
    doc_id       BLOB NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    ord          INTEGER NOT NULL,
    name         TEXT NOT NULL,
    timestamp_ms INTEGER,
    PRIMARY KEY (doc_id, ord)
) WITHOUT ROWID;

-- Page tags (from .content "pageTags").
CREATE TABLE page_tags (
    doc_id       BLOB NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    ord          INTEGER NOT NULL,
    page_id      BLOB NOT NULL CHECK (length(page_id) = 16),
    name         TEXT NOT NULL,
    timestamp_ms INTEGER,
    PRIMARY KEY (doc_id, ord)
) WITHOUT ROWID;

-- Local-only last-opened record (LIB-16): never written to the server.
CREATE TABLE local_open (
    doc_id    BLOB PRIMARY KEY REFERENCES documents (id) ON DELETE CASCADE,
    page      INTEGER NOT NULL,
    opened_ms INTEGER NOT NULL
) WITHOUT ROWID;
