// SPDX-License-Identifier: AGPL-3.0-or-later
//! Quitting while an export draws (E15 re-review R2): `abandon` removes every unfinished file, also
//! those of the page being drawn, and touches nothing else. In a file of its own: the list of live
//! files is the process's, so these tests take turns and no other test runs beside them.
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pl_format::fixtures;
use pl_format::ids::PageId;
use pl_render::error::RenderError;
use pl_render::export::{
    ExportFormat, ExportJob, ExportPage, ExportedFile, FileIdentity, abandon, export, export_rmdoc,
    resume,
};
use pl_render::geom::{Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry};
use pl_render::pens::PenRegistry;
use pl_render::vector::FontSet;

/// One test at a time, with the list open at its start and at its end.
struct Turn(#[allow(dead_code, reason = "held, not read")] MutexGuard<'static, ()>);

impl Turn {
    fn take() -> Turn {
        static TURN: Mutex<()> = Mutex::new(());
        Turn(TURN.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        resume();
    }
}

fn job(dest: PathBuf, format: ExportFormat, pages: usize) -> ExportJob {
    let page = ExportPage {
        desc: PageDescriptor {
            doc: DocKey(1),
            page: PageId(uuid::Uuid::nil()),
            number: 1,
            geometry: PageGeometry::note(NOTE_W, NOTE_H),
            rm: None,
            template: None,
            background: Background::None,
        },
        rm_bytes: Some(Arc::from(fixtures::dense_page(1, 1000))),
        template: None,
        text: Vec::new(),
        hide_template: false,
        anchors: Vec::new(),
        images: Vec::new(),
    };
    ExportJob {
        source_pdf: None,
        password: None,
        keep_password: false,
        pages: vec![page; pages],
        fonts: FontSet::default(),
        format,
        replace: FileIdentity::of(&dest),
        dest,
    }
}

/// Exports `job`, calling `drawn` with the number of each page that was drawn.
fn run(job: &ExportJob, drawn: &dyn Fn(u32)) -> Result<Vec<ExportedFile>, RenderError> {
    export(
        job,
        &PenRegistry::builtin(),
        &|n, _| drawn(n),
        &AtomicBool::new(false),
    )
}

/// The names in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn quitting_while_a_page_is_drawn_leaves_no_file_of_the_set() {
    let _turn = Turn::take();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("keep.txt"), b"the user's").unwrap();
    let job = job(
        dir.path().join("notes.png"),
        ExportFormat::Png { dpi: 300 },
        60,
    );
    std::thread::scope(|scope| {
        let drawing = scope.spawn(|| run(&job, &|_| {}));
        // Two pages are finished and the third one is being drawn.
        let deadline = Instant::now() + Duration::from_secs(120);
        while !dir.path().join("notes-003.png.part").exists() {
            assert!(Instant::now() < deadline, "the third page never started");
            std::thread::sleep(Duration::from_millis(1));
        }
        abandon();
        // The process may end here: the thread that draws is not waited for.
        assert_eq!(names(dir.path()), ["keep.txt"]);
        assert!(matches!(
            drawing.join().unwrap(),
            Err(RenderError::Cancelled)
        ));
    });
    assert_eq!(
        names(dir.path()),
        ["keep.txt"],
        "nothing came back afterwards"
    );
}

#[test]
fn quitting_before_the_files_get_their_names_leaves_none() {
    let _turn = Turn::take();
    for (format, name) in [
        (ExportFormat::Pdf, "notes.pdf"),
        (ExportFormat::Png { dpi: 72 }, "notes.png"),
        (ExportFormat::Svg, "notes.svg"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        // For the PDF a file the user agreed to replace: it stays, as the new one never comes.
        let dest = dir.path().join(name);
        std::fs::write(&dest, b"the user's own file").unwrap();
        let ended = run(&job(dest.clone(), format, 2), &|n| {
            if n == 2 {
                abandon();
                assert_eq!(names(dir.path()), [name]);
            }
        });
        assert!(matches!(ended, Err(RenderError::Cancelled)), "{format:?}");
        assert_eq!(names(dir.path()), [name]);
        assert!(std::fs::read(&dest).unwrap() == b"the user's own file");
        resume();
    }
}

#[test]
fn quitting_keeps_every_finished_file_and_refuses_new_ones() {
    let _turn = Turn::take();
    let dir = tempfile::tempdir().unwrap();
    let blobs = tempfile::tempdir().unwrap();
    let blob = blobs.path().join("blob");
    std::fs::write(&blob, b"synthetic").unwrap();
    let files = [("a/one.rm".to_owned(), blob)];
    let bundle = |name: &str| export_rmdoc(&files, &dir.path().join(name), None);
    let replaced = dir.path().join("notes.pdf");
    std::fs::write(&replaced, b"an earlier export").unwrap();
    run(&job(replaced.clone(), ExportFormat::Pdf, 1), &|_| {}).unwrap();
    let png = || {
        job(
            dir.path().join("pages.png"),
            ExportFormat::Png { dpi: 72 },
            2,
        )
    };
    run(&png(), &|_| {}).unwrap();
    bundle("notes.rmdoc").unwrap();
    let written = ["notes.pdf", "notes.rmdoc", "pages-001.png", "pages-002.png"];
    assert_eq!(names(dir.path()), written);
    abandon();
    assert_eq!(names(dir.path()), written, "finished files stay");
    assert!(std::fs::read(&replaced).unwrap().starts_with(b"%PDF"));
    // The list is closed: nothing is written any more.
    assert!(matches!(run(&png(), &|_| {}), Err(RenderError::Cancelled)));
    assert!(matches!(bundle("late.rmdoc"), Err(RenderError::Cancelled)));
    assert_eq!(names(dir.path()), written);
    // The next start opens it again.
    resume();
    assert!(bundle("late.rmdoc").is_ok());
}

#[test]
fn a_file_that_took_the_name_since_is_not_removed() {
    let _turn = Turn::take();
    let dir = tempfile::tempdir().unwrap();
    let theirs = dir.path().join("notes-001.png.part");
    let ended = run(
        &job(
            dir.path().join("notes.png"),
            ExportFormat::Png { dpi: 72 },
            2,
        ),
        &|n| {
            if n == 1 {
                abandon();
                std::fs::write(&theirs, b"a download that started since").unwrap();
            }
        },
    );
    assert!(matches!(ended, Err(RenderError::Cancelled)));
    assert_eq!(names(dir.path()), ["notes-001.png.part"]);
    assert!(std::fs::read(&theirs).unwrap() == b"a download that started since");
}
