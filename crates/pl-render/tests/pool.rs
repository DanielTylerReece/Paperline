// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C2b: the MuPDF worker pool against synthetic PDFs (spec §8.2, §13.1 "MuPDF page error").

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, bounded};
use pl_render::error::RenderError;
use pl_render::geom::DocKey;
use pl_render::pool::{MemoryMode, Priority, RenderEvent, RenderPool, TILE_PX, TileRequest};
use pl_testkit::pdf;
use zeroize::Zeroizing;

const DOC: DocKey = DocKey(7);
const WAIT: Duration = Duration::from_secs(20); // debug-build MuPDF on a loaded build host

fn write(dir: &tempfile::TempDir, name: &str, bytes: Vec<u8>) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn pool(workers: usize) -> (RenderPool, Receiver<RenderEvent>) {
    let (tx, rx) = bounded(256);
    (RenderPool::new(workers, 64 << 20, tx), rx)
}

fn tile(page: u32, level: i8, t: (u16, u16), epoch: u64) -> TileRequest {
    TileRequest {
        doc: DOC,
        page,
        level,
        tiles: vec![t],
        priority: Priority::Visible,
        epoch,
    }
}

/// The next event matching `want`, skipping others; panics after `WAIT`.
fn next<T>(rx: &Receiver<RenderEvent>, mut want: impl FnMut(RenderEvent) -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let ev = rx.recv_timeout(left).expect("event before the deadline");
        if let Some(t) = want(ev) {
            return t;
        }
    }
}

fn next_tile(
    rx: &Receiver<RenderEvent>,
) -> (pl_render::pool::TileKey, pl_render::pool::PooledBuffer) {
    next(rx, |ev| match ev {
        RenderEvent::Tile { key, buf, .. } => Some((key, buf)),
        RenderEvent::PageError { reason, .. } => panic!("page error: {reason}"),
        _ => None,
    })
}

fn rgba(buf: &pl_render::pool::PooledBuffer, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * buf.width() + x) * 4) as usize;
    let s = buf.as_slice();
    [s[i], s[i + 1], s[i + 2], s[i + 3]]
}

#[test]
fn a_tile_is_opaque_white_paper_with_dark_placeholder_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "text.pdf", pdf::text_pdf(2, 612.0, 792.0, 1));
    let (pool, rx) = pool(2);
    pool.open(DOC, path, None);
    pool.request_tiles(tile(0, 0, (0, 0), 0));
    let (key, buf) = next_tile(&rx);
    assert_eq!((key.page, key.level, key.tx, key.ty), (0, 0, 0, 0));
    assert_eq!((buf.width(), buf.height()), (TILE_PX, TILE_PX));
    assert_eq!(
        rgba(&buf, 5, 5),
        [255, 255, 255, 255],
        "white opaque paper in the margin"
    );
    let dark = buf
        .as_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] < 128)
        .count();
    assert!(
        dark > 200,
        "the placeholder line (72 pt in = 226 px) is inside tile (0,0): {dark}"
    );
    pool.shutdown();
}

#[test]
fn edge_tiles_are_cropped_to_the_page_raster() {
    // 612 × 792 pt at level 0 = 1921 × 2486 px (226/72 px per pt): 4 × 5 tiles, the last ones partial.
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "text.pdf", pdf::text_pdf(1, 612.0, 792.0, 1));
    let (pool, rx) = pool(1);
    pool.open(DOC, path, None);
    pool.request_tiles(tile(0, 0, (3, 4), 0));
    let (_, buf) = next_tile(&rx);
    assert_eq!(
        (buf.width(), buf.height()),
        (1921 - 3 * 512, 2486 - 4 * 512)
    );
    // One job, so latest-wins cannot drop the outside tile: (4, 0) lies past the page and is
    // skipped (no event, no page error), then (0, 1) renders.
    pool.request_tiles(TileRequest {
        tiles: vec![(4, 0), (0, 1)],
        ..tile(0, 0, (0, 0), 0)
    });
    let (key, _) = next_tile(&rx);
    assert_eq!((key.tx, key.ty), (0, 1));
}

#[test]
fn requests_older_than_the_current_epoch_are_skipped() {
    // Two pages on one worker, so latest-wins never merges the stale request into the fresh one:
    // both reach the worker, which must skip the stale one.
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "text.pdf", pdf::text_pdf(2, 612.0, 792.0, 1));
    let (pool, rx) = pool(1);
    pool.open(DOC, path, None);
    pool.set_epoch(DOC, 5);
    pool.request_tiles(tile(0, 0, (1, 1), 4));
    pool.request_tiles(tile(1, 0, (2, 2), 5));
    let (key, _) = next_tile(&rx);
    assert_eq!(
        (key.page, key.tx, key.ty),
        (1, 2, 2),
        "the epoch-4 request never rendered"
    );
    // A text job has no per-tile check: only the stale check before a job starts skips it.
    pool.request_text(DOC, 0, 4);
    pool.request_text(DOC, 1, 5);
    let (page, epoch) = next(&rx, |ev| match ev {
        RenderEvent::Text { page, epoch, .. } => Some((page, epoch)),
        _ => None,
    });
    assert_eq!((page, epoch), (1, 5), "the epoch-4 text request never ran");
}

#[test]
fn info_reads_rotated_crop_boxes_without_loading_pages() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "rot.pdf", pdf::rotated_cropped_pdf(1));
    let (pool, rx) = pool(2);
    pool.open(DOC, path, None);
    pool.request_info(DOC);
    let info = next(&rx, |ev| match ev {
        RenderEvent::Info { info, .. } => Some(info.unwrap()),
        _ => None,
    });
    let got: Vec<(f32, f32, u16)> = info
        .pages
        .iter()
        .map(|b| (b.crop_w_pt, b.crop_h_pt, b.rotate))
        .collect();
    assert_eq!(
        got,
        vec![
            (540.0, 696.0, 0),
            (540.0, 696.0, 90),
            (540.0, 696.0, 180),
            (540.0, 696.0, 270)
        ]
    );
}

#[test]
fn info_and_a_far_page_tile_stay_cheap_at_2400_pages() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "big.pdf", pdf::text_pdf(2400, 612.0, 792.0, 2));
    let (pool, rx) = pool(2);
    pool.open(DOC, path, None);
    let start = Instant::now();
    pool.request_info(DOC);
    let info = next(&rx, |ev| match ev {
        RenderEvent::Info { info, .. } => Some(info.unwrap()),
        _ => None,
    });
    assert_eq!(info.pages.len(), 2400);
    pool.request_tiles(tile(2399, -4, (0, 0), 0));
    let (key, _) = next_tile(&rx);
    assert_eq!(key.page, 2399);
    assert!(
        start.elapsed() < Duration::from_secs(15),
        "debug build, generous: {:?}",
        start.elapsed()
    );
}

#[test]
fn a_password_pdf_asks_once_and_renders_after_the_right_password() {
    let dir = tempfile::tempdir().unwrap();
    // The pool before encrypted_pdf: starting it builds MuPDF's AES tables once (G15), ahead of
    // this thread's AES use (G47).
    let (pool, rx) = pool(3);
    let path = write(&dir, "lock.pdf", pdf::encrypted_pdf("synthetic-pass", 1));
    pool.open(DOC, path.clone(), None);
    next(&rx, |ev| {
        matches!(ev, RenderEvent::NeedsPassword { doc } if doc == DOC).then_some(())
    });
    pool.request_tiles(tile(1, 0, (0, 0), 0));
    next(&rx, |ev| match ev {
        RenderEvent::PageError {
            reason: RenderError::Password,
            page: 1,
            ..
        } => Some(()),
        RenderEvent::NeedsPassword { .. } => panic!("NeedsPassword must be sent once per open"),
        _ => None,
    });
    pool.close(DOC);
    pool.open(DOC, path.clone(), Some(Zeroizing::new("wrong".to_owned())));
    next(&rx, |ev| {
        matches!(ev, RenderEvent::NeedsPassword { .. }).then_some(())
    });
    pool.close(DOC);
    pool.open(DOC, path, Some(Zeroizing::new("synthetic-pass".to_owned())));
    pool.request_tiles(tile(1, 0, (0, 0), 0)); // page 1 runs on worker 1 of 3: every worker authenticated
    let (key, _) = next_tile(&rx);
    assert_eq!(key.page, 1);
}

#[test]
fn a_failing_page_reports_an_error_and_the_worker_keeps_working() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "text.pdf", pdf::text_pdf(2, 612.0, 792.0, 1));
    let (pool, rx) = pool(1);
    pool.open(DOC, path, None);
    pool.request_tiles(tile(99, 0, (0, 0), 0));
    next(&rx, |ev| {
        matches!(ev, RenderEvent::PageError { page: 99, .. }).then_some(())
    });
    pool.request_tiles(tile(1, 0, (0, 0), 0));
    assert_eq!(next_tile(&rx).0.page, 1);
}

#[test]
fn text_search_and_links_requests_each_answer_with_their_event() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "links.pdf", pdf::linked_pdf(1));
    let (pool, rx) = pool(2);
    pool.open(DOC, path, None);
    pool.request_text(DOC, 0, 3);
    next(&rx, |ev| {
        matches!(
            ev,
            RenderEvent::Text {
                page: 0,
                epoch: 3,
                ..
            }
        )
        .then_some(())
    });
    pool.request_search(DOC, 1, "placeholder".to_owned(), 3);
    next(&rx, |ev| {
        matches!(
            ev,
            RenderEvent::SearchHits {
                page: 1,
                epoch: 3,
                ..
            }
        )
        .then_some(())
    });
    pool.request_links(DOC, 0);
    next(&rx, |ev| {
        matches!(ev, RenderEvent::Links { page: 0, .. }).then_some(())
    });
}

#[test]
fn shutdown_joins_the_workers_and_closes_the_channel() {
    let (pool, rx) = pool(3);
    assert_eq!(pool.workers(), 3);
    pool.shutdown();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(5)),
        Err(crossbeam_channel::RecvTimeoutError::Disconnected)
    ));
}

#[test]
fn zero_workers_means_cores_minus_one_and_at_least_one() {
    let (pool, _rx) = pool(0);
    let cores = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1);
    assert_eq!(pool.workers(), cores.saturating_sub(1).max(1));
}

// --- Added by Task C2b beyond the plan's list: cancellation between tiles, shutdown with a full
// --- channel, prefetch pausing, locked and missing documents, thread safety.

/// Twenty tiles of page 0 at level 4 (612 × 792 pt = 4689 × 6068 px: 10 × 12 tiles), all inside.
fn twenty_tiles(epoch: u64) -> TileRequest {
    let tiles = (0..20_u16).map(|i| (i % 5, i / 5)).collect();
    TileRequest {
        doc: DOC,
        page: 0,
        level: 4,
        tiles,
        priority: Priority::Visible,
        epoch,
    }
}

#[test]
fn a_tile_job_stops_between_tiles_once_its_epoch_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "text.pdf", pdf::text_pdf(1, 612.0, 792.0, 1));
    // Room for one event: the worker can be at most two tiles ahead of this test.
    let (tx, rx) = bounded(1);
    let pool = RenderPool::new(1, 64 << 20, tx);
    pool.open(DOC, path, None);
    pool.request_tiles(twenty_tiles(1));
    assert_eq!(next_tile(&rx).0.level, 4);
    pool.set_epoch(DOC, 2);
    pool.request_tiles(tile(0, 0, (0, 0), 2));
    let mut stale = 1;
    while next_tile(&rx).0.level == 4 {
        stale += 1;
    }
    assert!(
        stale <= 3,
        "the job stopped within a tile of the epoch change, not after {stale} of 20 tiles"
    );
}

#[test]
fn shutdown_returns_while_the_event_channel_is_full() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "text.pdf", pdf::text_pdf(1, 612.0, 792.0, 1));
    let (tx, rx) = bounded(1);
    let pool = RenderPool::new(1, 64 << 20, tx);
    pool.open(DOC, path, None);
    pool.request_tiles(twenty_tiles(0));
    // Once a tile waits in the channel, the worker's next send has nowhere to go.
    let deadline = Instant::now() + WAIT;
    while !rx.is_full() {
        assert!(Instant::now() < deadline, "no tile arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
    let (done_tx, done_rx) = bounded(1);
    std::thread::spawn(move || {
        pool.shutdown();
        let _ = done_tx.send(());
    });
    assert!(
        done_rx.recv_timeout(WAIT).is_ok(),
        "shutdown hung on a worker blocked by the full channel"
    );
    drop(rx); // kept alive until here, so the channel stayed full
}

#[test]
fn pressure_pauses_prefetch_work_and_normal_resumes_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "text.pdf", pdf::text_pdf(2, 612.0, 792.0, 1));
    let (pool, rx) = pool(1);
    pool.open(DOC, path, None);
    pool.set_memory_mode(MemoryMode::Pressure);
    pool.request_search(DOC, 1, "placeholder".to_owned(), 0); // the Prefetch lane
    let mut thumb = tile(0, -4, (0, 0), 0);
    thumb.priority = Priority::Thumbnail; // served after Prefetch unless Prefetch is paused
    pool.request_tiles(thumb);
    next(&rx, |ev| match ev {
        RenderEvent::Tile { .. } => Some(()),
        RenderEvent::SearchHits { .. } => panic!("prefetch work ran under memory pressure"),
        _ => None,
    });
    pool.set_memory_mode(MemoryMode::Normal);
    next(&rx, |ev| {
        matches!(ev, RenderEvent::SearchHits { page: 1, .. }).then_some(())
    });
}

#[test]
fn a_locked_document_answers_info_with_password_and_a_missing_file_with_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let (pool, rx) = pool(2); // before encrypted_pdf (G47), as above
    let path = write(&dir, "lock.pdf", pdf::encrypted_pdf("synthetic-pass", 1));
    pool.open(DOC, path, None);
    next(&rx, |ev| {
        matches!(ev, RenderEvent::NeedsPassword { doc } if doc == DOC).then_some(())
    });
    pool.request_info(DOC);
    next(&rx, |ev| match ev {
        RenderEvent::Info {
            doc,
            info: Err(RenderError::Password),
        } if doc == DOC => Some(()),
        RenderEvent::Info { .. } => panic!("info of a locked document must fail with Password"),
        _ => None,
    });

    let missing = DocKey(8);
    pool.open(missing, dir.path().join("missing.pdf"), None);
    next(&rx, |ev| match ev {
        RenderEvent::Info {
            doc,
            info: Err(RenderError::MuPdf(_)),
        } if doc == missing => Some(()),
        _ => None,
    });
    pool.request_tiles(TileRequest {
        doc: missing,
        ..tile(1, 0, (0, 0), 0)
    });
    next(&rx, |ev| {
        matches!(ev, RenderEvent::PageError { doc, page: 1, .. } if doc == missing).then_some(())
    });

    pool.close(DOC);
    pool.request_text(DOC, 0, 0);
    next(&rx, |ev| {
        matches!(
            ev,
            RenderEvent::PageError {
                doc: DOC,
                page: 0,
                ..
            }
        )
        .then_some(())
    });
}

#[test]
fn the_pool_is_shared_across_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<RenderPool>();
}
