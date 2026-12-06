// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C13b: the pool and tessellation open the documented spans (spec §16.4 zones). Each one is
//! entered and exited on one thread in nested order, as a Tracy zone must be, and carries only ids
//! and counts, never text or paths.

use std::cell::RefCell;
use std::fmt::Debug;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

/// One span: its name, its fields in order, and how often it was entered and exited.
#[derive(Clone, Debug)]
struct Seen {
    name: &'static str,
    fields: Vec<(&'static str, Value)>,
    entered: u32,
    exited: u32,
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
        log.spans.push(Seen {
            name: attrs.metadata().name(),
            fields: fields.0,
            entered: 0,
            exited: 0,
        });
        Id::from_u64(log.spans.len() as u64)
    }
    fn record(&self, id: &Id, values: &Record<'_>) {
        let mut fields = Fields(Vec::new());
        values.record(&mut fields);
        self.with(id, |seen| seen.fields.extend(fields.0));
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, _: &Event<'_>) {}
    fn enter(&self, id: &Id) {
        self.with(id, |seen| seen.entered += 1);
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

    // The pool: one tile, then the three text jobs (text, search, links) on the same page.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pdf");
    std::fs::write(&path, pl_testkit::pdf::text_pdf(1, 612.0, 792.0, 1)).unwrap();
    let (tx, rx) = crossbeam_channel::bounded(8);
    let pool = RenderPool::new(1, 16 << 20, tx);
    let doc = DocKey(1);
    pool.open(doc, path, None);
    pool.request_tiles(TileRequest {
        doc,
        page: 0,
        level: 0,
        tiles: vec![(0, 0)],
        priority: Priority::Visible,
        epoch: 0,
    });
    wait_for(&rx, |e| matches!(e, RenderEvent::Tile { .. }));
    pool.request_text(doc, 0, 0);
    wait_for(&rx, |e| matches!(e, RenderEvent::Text { .. }));
    pool.request_search(doc, 0, "placeholder".to_owned(), 0);
    wait_for(
        &rx,
        |e| matches!(e, RenderEvent::SearchHits { quads, .. } if !quads.is_empty()),
    );
    pool.request_links(doc, 0);
    wait_for(&rx, |e| matches!(e, RenderEvent::Links { .. }));
    pool.shutdown(); // joins the worker: its spans are all closed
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
    let ids = vec![("doc", U64(1)), ("page", U64(0))];
    assert_eq!(
        fields_of(&pool_spans, SPAN_TILE),
        [vec![("doc", U64(1)), ("page", U64(0)), ("level", I64(0))]],
        "one zone per rendered tile"
    );
    assert_eq!(
        fields_of(&pool_spans, SPAN_DISPLAY_LIST),
        vec![ids.clone()],
        "the page's display list is recorded once, on the first job's miss"
    );
    assert_eq!(
        fields_of(&pool_spans, SPAN_TEXT),
        [ids.clone(), ids.clone(), ids],
        "one zone per text, search and links job"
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
