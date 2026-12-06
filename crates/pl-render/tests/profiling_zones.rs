// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C13b: the pool and tessellation open the documented spans (spec §16.4 zones). Each one is
//! entered and exited on one thread in nested order, as a Tracy zone must be, covers the work it
//! names (not the wait for a full event channel), and carries only ids and counts, never text or
//! paths. Tracy names each zone by its span name alone (`profiling::ZoneConfig`), so zones of one
//! kind share a name whatever their field values.

use std::cell::RefCell;
use std::fmt::Debug;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use pl_format::rm::file::RmFile;
use pl_format::rm::scene::ItemView;
use pl_render::geom::DocKey;
use pl_render::ink::tessellate_page;
use pl_render::pens::PenRegistry;
use pl_render::pool::{Priority, RenderEvent, RenderPool, TileRequest};
use pl_render::profiling::{
    SPAN_DISPLAY_LIST, SPAN_TESSELLATE_CHUNK, SPAN_TESSELLATE_PAGE, SPAN_TEXT, SPAN_TILE,
};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

const WAIT: Duration = Duration::from_secs(30); // debug-build MuPDF on a loaded build host

/// A field as the span recorded it: integers stay integers, every other kind is text.
#[derive(Clone, Debug, PartialEq)]
enum Value {
    U64(u64),
    I64(i64),
    Text(String),
}
use Value::{I64, U64};

/// One span: its id, name and fields in order, how often it was entered and exited, and the span
/// that was innermost on the entering thread when it was first entered.
#[derive(Clone, Debug)]
struct Seen {
    id: u64,
    name: &'static str,
    fields: Vec<(&'static str, Value)>,
    entered: u32,
    exited: u32,
    parent: Option<u64>,
}

struct Fields(Vec<(&'static str, Value)>);

impl Visit for Fields {
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.push((field.name(), U64(value)));
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.push((field.name(), I64(value)));
    }
    // Every other kind (str, bool, f64, i128, u128, bytes, errors, Debug) arrives here.
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0
            .push((field.name(), Value::Text(format!("{value:?}"))));
    }
}

/// What the subscriber saw, shared with the test.
#[derive(Default)]
struct Log {
    spans: Vec<Seen>,
    /// Enters and exits that a Tracy zone could not follow (tracing-tracy pairs them per thread,
    /// last in, first out).
    misnested: Vec<String>,
}

thread_local! {
    /// The spans entered on this thread and not yet exited, innermost last.
    static ENTERED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Records every span created anywhere in the process (pool workers and rayon threads included).
struct Recorder(Arc<Mutex<Log>>);

impl Recorder {
    fn with<T>(&self, id: &Id, f: impl FnOnce(&mut Seen) -> T) -> T {
        let mut log = self.0.lock().unwrap();
        let index = usize::try_from(id.into_u64() - 1).unwrap();
        f(&mut log.spans[index])
    }
}

impl Subscriber for Recorder {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        let mut fields = Fields(Vec::new());
        attrs.record(&mut fields);
        let mut log = self.0.lock().unwrap();
        let id = log.spans.len() as u64 + 1;
        log.spans.push(Seen {
            id,
            name: attrs.metadata().name(),
            fields: fields.0,
            entered: 0,
            exited: 0,
            parent: None,
        });
        Id::from_u64(id)
    }
    fn record(&self, id: &Id, values: &Record<'_>) {
        let mut fields = Fields(Vec::new());
        values.record(&mut fields);
        self.with(id, |seen| seen.fields.extend(fields.0));
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, _: &Event<'_>) {}
    fn enter(&self, id: &Id) {
        let parent = ENTERED.with(|stack| stack.borrow().last().copied());
        self.with(id, |seen| {
            if seen.entered == 0 {
                seen.parent = parent;
            }
            seen.entered += 1;
        });
        ENTERED.with(|stack| stack.borrow_mut().push(id.into_u64()));
    }
    fn exit(&self, id: &Id) {
        let name = self.with(id, |seen| {
            seen.exited += 1;
            seen.name
        });
        let top = ENTERED.with(|stack| stack.borrow_mut().pop());
        if top != Some(id.into_u64()) {
            let thread = std::thread::current().name().map(str::to_owned);
            self.0.lock().unwrap().misnested.push(format!(
                "{name} exited on {thread:?} while the innermost entered span there was {top:?}"
            ));
        }
    }
}

/// Waits for the first event `want` accepts; a page error or `WAIT` without one fails the test.
fn wait_for(rx: &Receiver<RenderEvent>, want: impl Fn(&RenderEvent) -> bool) {
    loop {
        let event = rx.recv_timeout(WAIT).expect("the pool answers");
        if let RenderEvent::PageError { reason, .. } = &event {
            panic!("page error: {reason}");
        }
        if want(&event) {
            return;
        }
    }
}

/// One worker whose events go through a one-slot channel, and the spans it opens.
struct Rig {
    pool: RenderPool,
    rx: Receiver<RenderEvent>,
    log: Arc<Mutex<Log>>,
}

impl Rig {
    /// Runs one job while the channel already holds another answer (`doc`'s page boxes), so the
    /// job's own answer waits in its send. Its zone, the `nth` span named `name`, must have closed
    /// by then: the zone covers the work, not the wait. Then takes both answers.
    fn answered(
        &self,
        doc: DocKey,
        (name, nth): (&str, usize),
        request: impl FnOnce(&RenderPool),
        want: impl Fn(&RenderEvent) -> bool,
    ) {
        self.pool.request_info(doc);
        request(&self.pool);
        let deadline = Instant::now() + WAIT;
        while !self.closed(name, nth) {
            assert!(
                Instant::now() < deadline,
                "{name} zone {nth} still open while its answer waits for the channel"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        wait_for(&self.rx, |e| matches!(e, RenderEvent::Info { .. }));
        wait_for(&self.rx, want);
    }

    /// Whether the `nth` span named `name` has been exited.
    fn closed(&self, name: &str, nth: usize) -> bool {
        let log = self.log.lock().unwrap();
        let mut named = log.spans.iter().filter(|s| s.name == name);
        named.nth(nth).is_some_and(|s| s.exited > 0)
    }
}

/// The spans named `name` among `spans`, in creation order.
fn named<'s>(spans: &'s [Seen], name: &str) -> Vec<&'s Seen> {
    spans.iter().filter(|s| s.name == name).collect()
}

/// Lines in `items`, groups included.
fn line_count(items: &[ItemView<'_>]) -> u64 {
    items
        .iter()
        .map(|item| match item {
            ItemView::Line(_) => 1,
            ItemView::Group(group) => line_count(&group.items),
            _ => 0,
        })
        .sum()
}

/// The fields of every span named `name` among `spans`, in creation order.
fn fields_of(spans: &[Seen], name: &str) -> Vec<Vec<(&'static str, Value)>> {
    spans
        .iter()
        .filter(|s| s.name == name)
        .map(|s| s.fields.clone())
        .collect()
}

/// The `lines` field of every chunk zone among `spans`, smallest first.
fn chunk_lines(spans: &[Seen]) -> Vec<u64> {
    let mut lines: Vec<u64> = fields_of(spans, SPAN_TESSELLATE_CHUNK)
        .into_iter()
        .map(|fields| match fields.as_slice() {
            [("lines", U64(n))] => *n,
            other => panic!("a chunk zone carries {other:?}"),
        })
        .collect();
    lines.sort_unstable();
    lines
}

/// Tessellates `bytes` and returns the spans it opened and the page's layer and line counts.
fn tessellate(log: &Mutex<Log>, bytes: &[u8]) -> (Vec<Seen>, u64, u64) {
    let file = RmFile::parse(bytes).unwrap();
    let scene = file.scene().unwrap();
    let layers = scene.layers().len() as u64;
    let lines = scene.layers().iter().map(|l| line_count(&l.items)).sum();
    let from = log.lock().unwrap().spans.len();
    let _ = tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 0);
    (log.lock().unwrap().spans[from..].to_vec(), layers, lines)
}

#[test]
fn rendering_a_tile_and_tessellating_a_page_open_the_documented_spans() {
    let log = Arc::new(Mutex::new(Log::default()));
    tracing::subscriber::set_global_default(Recorder(log.clone())).unwrap();

    // The pool. Document 1: text first, so its display list is recorded inside the text zone, then a
    // tile, then links. Document 2: a search first, so its display list is recorded inside the search
    // zone. One worker, one channel slot (see `Rig::answered`).
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::bounded(1);
    let rig = Rig {
        pool: RenderPool::new(1, 16 << 20, tx),
        rx,
        log: log.clone(),
    };
    let (one, two) = (DocKey(1), DocKey(2));
    for (doc, name, seed) in [(one, "a.pdf", 1), (two, "b.pdf", 2)] {
        let path = dir.path().join(name);
        std::fs::write(&path, pl_testkit::pdf::text_pdf(1, 612.0, 792.0, seed)).unwrap();
        rig.pool.open(doc, path, None);
    }
    rig.answered(
        one,
        (SPAN_TEXT, 0),
        |p| p.request_text(one, 0, 0),
        |e| matches!(e, RenderEvent::Text { .. }),
    );
    let tile = TileRequest {
        doc: one,
        page: 0,
        level: 0,
        tiles: vec![(0, 0)],
        priority: Priority::Visible,
        epoch: 0,
    };
    rig.answered(
        one,
        (SPAN_TILE, 0),
        |p| p.request_tiles(tile),
        |e| matches!(e, RenderEvent::Tile { .. }),
    );
    rig.answered(
        two,
        (SPAN_TEXT, 1),
        |p| p.request_search(two, 0, "placeholder".to_owned(), 0),
        |e| matches!(e, RenderEvent::SearchHits { quads, .. } if !quads.is_empty()),
    );
    rig.answered(
        one,
        (SPAN_TEXT, 2),
        |p| p.request_links(one, 0),
        |e| matches!(e, RenderEvent::Links { .. }),
    );
    rig.pool.shutdown(); // joins the worker: its spans are all closed
    let pool_spans = log.lock().unwrap().spans.clone();

    // Tessellation: 10 lines in one chunk on this thread, then 300 lines in two chunks on rayon.
    let (dense, dense_layers, dense_lines) =
        tessellate(&log, &pl_format::fixtures::dense_page(1, 2000));
    let (wide, wide_layers, wide_lines) =
        tessellate(&log, &pl_format::fixtures::pen_page(1, 15, 300, 4));

    let log = log.lock().unwrap();
    let seen: Vec<&str> = log.spans.iter().map(|s| s.name).collect();
    for want in [
        SPAN_TILE,
        SPAN_DISPLAY_LIST,
        SPAN_TEXT,
        SPAN_TESSELLATE_PAGE,
        SPAN_TESSELLATE_CHUNK,
    ] {
        assert!(seen.contains(&want), "{want} missing from {seen:?}");
    }

    // Fields: ids and counts only, exactly the documented ones.
    let ids = |doc| vec![("doc", U64(doc)), ("page", U64(0))];
    assert_eq!(
        fields_of(&pool_spans, SPAN_TILE),
        [vec![("doc", U64(1)), ("page", U64(0)), ("level", I64(0))]],
        "one zone per rendered tile"
    );
    assert_eq!(
        fields_of(&pool_spans, SPAN_DISPLAY_LIST),
        [ids(1), ids(2)],
        "each page's display list is recorded once, on the first job's miss"
    );
    assert_eq!(
        fields_of(&pool_spans, SPAN_TEXT),
        [ids(1), ids(2), ids(1)],
        "one zone per text, search and links job"
    );

    // Extents: each display list is recorded inside the job that needed it (text on document 1,
    // search on document 2); the zone name is the same for both documents.
    let (texts, lists) = (
        named(&pool_spans, SPAN_TEXT),
        named(&pool_spans, SPAN_DISPLAY_LIST),
    );
    let parents: Vec<Option<u64>> = lists.iter().map(|s| s.parent).collect();
    assert_eq!(
        parents,
        [Some(texts[0].id), Some(texts[1].id)],
        "each display list nests in the text or search zone that recorded it"
    );
    assert!(
        lists[0].name == lists[1].name && lists[0].fields != lists[1].fields,
        "one zone name for different field values"
    );
    // A one-chunk batch runs on the calling thread, inside the page zone.
    let (page, chunk) = (
        named(&dense, SPAN_TESSELLATE_PAGE),
        named(&dense, SPAN_TESSELLATE_CHUNK),
    );
    assert_eq!(
        chunk[0].parent,
        Some(page[0].id),
        "the chunk nests in its page"
    );
    assert_eq!(
        (dense_layers, dense_lines, wide_layers, wide_lines),
        (1, 10, 1, 300)
    );
    for (spans, layers) in [(&dense, dense_layers), (&wide, wide_layers)] {
        assert_eq!(
            fields_of(spans, SPAN_TESSELLATE_PAGE),
            [vec![("layers", U64(layers))]]
        );
    }
    assert_eq!(chunk_lines(&dense), [10], "a batch of one chunk");
    assert_eq!(chunk_lines(&wide), [44, 256], "256-line chunks on rayon");

    // Every pl-render span carries integers only: no needle, path, name or other text.
    for s in log
        .spans
        .iter()
        .filter(|s| s.name.starts_with("pl_render::"))
    {
        for (field, value) in &s.fields {
            assert!(
                matches!(value, U64(_) | I64(_)),
                "{}: field {field} carries {value:?}, not an id or a count",
                s.name
            );
        }
    }

    // Zones: every span entered and exited exactly once, nested on one thread (Tracy's rule).
    for s in &log.spans {
        assert_eq!((s.entered, s.exited), (1, 1), "{} entered/exited", s.name);
    }
    assert!(log.misnested.is_empty(), "{:?}", log.misnested);
}
