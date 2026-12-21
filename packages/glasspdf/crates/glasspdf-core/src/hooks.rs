//! Optional host hooks: cancellation, progress, the clock and ids a write
//! stamps into the file, and the image assets a `stamp_image` edit names.
//!
//! A host binds one [`PdfHooks`] to a document with
//! [`PdfDocument::open_with_hooks`](crate::PdfDocument::open_with_hooks)
//! (which covers the open's own page walk) or
//! [`PdfDocument::with_hooks`](crate::PdfDocument::with_hooks); a document
//! without one uses [`SystemHooks`]. Every page walk the core makes (the
//! open, a census, a search, table detection, the text-layer check, an
//! annotation or form read, a write's page loop) asks
//! [`PdfHooks::is_cancelled`] before each page and reports each page it
//! finishes; the renders that verify a write ask before each render; and a
//! transaction asks before each edit. A cancelled call returns
//! [`PdfErrorKind::Cancelled`](crate::PdfErrorKind::Cancelled) and emits
//! nothing, so the check is between pages: one page, or one PDFium call
//! (a render, a save), is never interrupted mid-way.

use std::time::SystemTime;

use crate::{PdfError, PdfErrorKind};

/// Where a long call is, reported after each unit of work it finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfProgress {
    /// A page walk finished `page_number` of `page_count`. Walks nest: an
    /// edit's verification walks pages inside a transaction's step.
    Page {
        page_number: usize,
        page_count: usize,
    },
    /// A transaction finished edit `edit_number` of `edit_count`.
    Edit {
        edit_number: usize,
        edit_count: usize,
    },
}

/// What a host may supply to the core's long or stamping calls. Every
/// method has a default, so a host overrides only what it needs; the
/// defaults are [`SystemHooks`].
pub trait PdfHooks: Send + Sync {
    /// Checked before each page of a walk and each edit of a transaction.
    /// `true` ends the call with `PdfErrorKind::Cancelled`.
    fn is_cancelled(&self) -> bool {
        false
    }

    /// Called after each page of a walk and each edit of a transaction.
    /// Runs under the PDFium lock, so it must be quick and must not call
    /// back into GlassPDF from another thread and wait for it.
    fn progress(&self, _progress: PdfProgress) {}

    /// The time a write stamps into an annotation's `/CreationDate` and
    /// `/M` and a filled text field's `/M`.
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    /// A fresh id for a created annotation: its `/NM` is `glasswork-`
    /// followed by this. Two annotations in one document need two ids.
    fn new_annotation_id(&self) -> String {
        uuid::Uuid::new_v4().to_string()
    }

    /// The bytes of the image asset a `stamp_image` edit names by
    /// `reference`: the core never opens a path, so the host resolves the
    /// reference under its own policy (a sandbox, a root, an upload store)
    /// and refuses more than `max_bytes` (`limits.max_image_bytes`) before
    /// reading further. The core checks the bytes again: PNG or JPEG only,
    /// within `max_bytes` and `limits.max_image_pixels`. The default refuses,
    /// so a host that resolves nothing stamps nothing. A host refuses with
    /// `InvalidRequest` a reference its policy denies, with `LimitExceeded`
    /// one over `max_bytes`, and with `Io` a lookup or read that failed.
    fn resolve_asset(&self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, PdfError> {
        let _ = max_bytes;
        Err(PdfError::new(
            PdfErrorKind::Unsupported,
            format!(
                "stamp_image refused: this host resolves no image assets, so {reference:?} \
                 cannot be read. Nothing was written."
            ),
        ))
    }
}

/// Never cancelled, reports nothing, stamps the system clock and random
/// v4 uuids, and resolves no image assets.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemHooks;

impl PdfHooks for SystemHooks {}

/// The walk check: `Cancelled` when the host asked to stop.
pub(crate) fn check_cancelled(hooks: &dyn PdfHooks) -> Result<(), crate::PdfError> {
    if hooks.is_cancelled() {
        return Err(crate::PdfError::new(
            crate::PdfErrorKind::Cancelled,
            "GlassPDF call cancelled by the host before it finished. Nothing was written.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::write::{AnnotationOp, StickyNoteOp};
    use crate::{PdfDocument, PdfErrorKind, PdfOperation, PdfTransaction};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, UNIX_EPOCH};

    /// Records progress; asks to stop once `stop_after_pages` pages (or
    /// `stop_after_edits` edits) were reported; stamps a fixed clock and
    /// numbered ids.
    #[derive(Default)]
    struct Recorder {
        stop_after_pages: Option<usize>,
        stop_after_edits: Option<usize>,
        cancel_checks: AtomicUsize,
        progress: Mutex<Vec<PdfProgress>>,
        ids: AtomicUsize,
    }

    impl Recorder {
        fn pages_reported(&self) -> usize {
            self.progress
                .lock()
                .unwrap()
                .iter()
                .filter(|progress| matches!(progress, PdfProgress::Page { .. }))
                .count()
        }

        fn edits_reported(&self) -> Vec<PdfProgress> {
            self.progress
                .lock()
                .unwrap()
                .iter()
                .filter(|progress| matches!(progress, PdfProgress::Edit { .. }))
                .copied()
                .collect()
        }
    }

    const FIXED_SECONDS: u64 = 1_700_000_000;
    const FIXED_PDF_DATE: &str = "D:20231114221320Z00'00'";

    impl PdfHooks for Recorder {
        fn is_cancelled(&self) -> bool {
            self.cancel_checks.fetch_add(1, Ordering::SeqCst);
            self.stop_after_pages
                .is_some_and(|pages| self.pages_reported() >= pages)
                || self
                    .stop_after_edits
                    .is_some_and(|edits| self.edits_reported().len() >= edits)
        }

        fn progress(&self, progress: PdfProgress) {
            self.progress.lock().unwrap().push(progress);
        }

        fn now(&self) -> SystemTime {
            UNIX_EPOCH + Duration::from_secs(FIXED_SECONDS)
        }

        fn new_annotation_id(&self) -> String {
            format!("fixed-{}", self.ids.fetch_add(1, Ordering::SeqCst) + 1)
        }
    }

    /// `pages` blank Letter pages: no text anywhere, so a census, a search
    /// and the text-layer check each walk every one of them.
    fn blank_pages(pages: usize) -> Vec<u8> {
        let kids = (0..pages)
            .map(|index| format!("{} 0 R", index + 3))
            .collect::<Vec<_>>()
            .join(" ");
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"),
        ];
        objects.extend(
            (0..pages).map(|_| "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".into()),
        );
        crate::testing::assemble_pdf(&objects)
    }

    fn open(bytes: Vec<u8>) -> Option<PdfDocument> {
        crate::testing::pdfium_or_skip(PdfDocument::open(bytes), "open")
    }

    fn assert_cancelled<T: std::fmt::Debug>(result: Result<T, crate::PdfError>, what: &str) {
        let error = result.expect_err(what);
        assert_eq!(error.kind, PdfErrorKind::Cancelled, "{what}: {error}");
    }

    /// The revision's promise: a Stop interrupts a 1,000-page census. Each
    /// whole-document read on a blank 1,000-page document stops at the
    /// first check after the host says so, having loaded exactly the pages
    /// before it, instead of walking the rest.
    #[test]
    fn a_stop_interrupts_every_page_walk_of_a_thousand_page_document_within_one_page() {
        let Some(document) = open(blank_pages(1000)) else {
            return;
        };
        type Read = fn(&PdfDocument) -> Result<(), crate::PdfError>;
        let reads: [(&str, Read); 8] = [
            ("text_census", |d| d.text_census().map(drop)),
            ("fonts", |d| d.fonts(usize::MAX).map(drop)),
            ("capabilities", |d| d.capabilities().map(drop)),
            ("search", |d| d.search("absent needle", 5).map(drop)),
            ("table_candidates", |d| d.table_candidates().map(drop)),
            ("annotations", |d| d.annotations().map(drop)),
            ("form_fields", |d| d.form_fields().map(drop)),
            ("plain_text", |d| d.plain_text().map(drop)),
        ];
        let mut document = document;
        for (what, read) in reads {
            let recorder = Arc::new(Recorder {
                stop_after_pages: Some(3),
                ..Recorder::default()
            });
            document = document.with_hooks(recorder.clone());
            assert_cancelled(read(&document), what);
            assert_eq!(
                recorder.pages_reported(),
                3,
                "{what}: the walk went on after the Stop"
            );
            // One check per page loaded, plus the one that stopped it.
            assert_eq!(recorder.cancel_checks.load(Ordering::SeqCst), 4, "{what}");
        }
        // Unhooked again, the same reads walk every page.
        let recorder = Arc::new(Recorder::default());
        let document = document.with_hooks(recorder.clone());
        let census = document.text_census().unwrap();
        assert_eq!(census.pages, 1000);
        assert_eq!(recorder.pages_reported(), 1000);
        assert!(!document.capabilities().unwrap().text_selection);

        // `pages` is a walk only on a handle PDFium reads lazily: one opened
        // from bytes answers from its open (`a_handle_walks_its_pages_once`).
        let recorder = Arc::new(Recorder {
            stop_after_pages: Some(3),
            ..Recorder::default()
        });
        let lazy = PdfDocument::open_reader(std::io::Cursor::new(blank_pages(1000)))
            .unwrap()
            .with_hooks(recorder.clone());
        assert_cancelled(lazy.pages(), "pages");
        assert_eq!(recorder.pages_reported(), 3, "pages: the walk went on");
        assert_eq!(recorder.cancel_checks.load(Ordering::SeqCst), 4, "pages");
        // A stopped walk is not kept as the handle's pages.
        let lazy = lazy.with_hooks(Arc::new(Recorder::default()));
        assert_eq!(lazy.pages().unwrap().len(), 1000);
    }

    /// A handle opened from bytes loaded every page to open, and keeps what
    /// that walk read: asking for its pages loads none of them again. A
    /// handle PDFium reads lazily walks its pages the first time they are
    /// asked for, and only then. The reader's open asked a 378-page handle
    /// for its pages straight after opening it: 247 ms of a 498 ms open
    /// (2026-12-04).
    #[test]
    fn a_handle_walks_its_pages_once() {
        let bytes = blank_pages(40);
        let Some(document) = open(bytes.clone()) else {
            return;
        };
        let recorder = Arc::new(Recorder::default());
        let document = document.with_hooks(recorder.clone());
        let pages = document.pages().unwrap();
        assert_eq!(pages.len(), 40);
        assert_eq!(recorder.pages_reported(), 0, "the open's walk was not kept");

        let recorder = Arc::new(Recorder::default());
        let lazy = PdfDocument::open_reader(std::io::Cursor::new(bytes))
            .unwrap()
            .with_hooks(recorder.clone());
        assert_eq!(lazy.pages().unwrap(), pages);
        assert_eq!(recorder.pages_reported(), 40);
        assert_eq!(lazy.pages().unwrap(), pages);
        assert_eq!(
            recorder.pages_reported(),
            40,
            "the second read walked again"
        );
    }

    /// The design's acceptance on the committed corpus: a cancelled search
    /// on the 120-page `long.pdf` returns `Cancelled` within one page.
    #[test]
    fn a_cancelled_search_on_long_pdf_stops_within_one_page() {
        let Some(document) = crate::corpus::open_fixture("long.pdf") else {
            return;
        };
        assert_eq!(document.page_count(), 120);
        let recorder = Arc::new(Recorder {
            stop_after_pages: Some(1),
            ..Recorder::default()
        });
        let document = document.with_hooks(recorder.clone());
        assert_cancelled(document.search("no such phrase anywhere", 10), "search");
        assert_eq!(recorder.pages_reported(), 1);
    }

    /// Progress is one report per page, in order, each naming the walk's
    /// length, and a census's pages agree with its per-page counts.
    #[test]
    fn a_census_reports_every_page_once_in_order() {
        let Some(document) = crate::corpus::open_fixture("long.pdf") else {
            return;
        };
        let recorder = Arc::new(Recorder::default());
        let document = document.with_hooks(recorder.clone());
        let census = document.text_census().unwrap();
        let reported = recorder.progress.lock().unwrap().clone();
        let expected = (1..=120)
            .map(|page_number| PdfProgress::Page {
                page_number,
                page_count: 120,
            })
            .collect::<Vec<_>>();
        assert_eq!(reported, expected);
        assert_eq!(census.per_page_chars.len(), 120);
        assert_eq!(census.per_page_chars.iter().sum::<usize>(), census.chars);
        assert!(census.pages_without_text().is_empty(), "{census:?}");
    }

    /// A bounded font census reads exactly its first `max_pages` pages,
    /// reports each of them (the last included) as a walk of that length,
    /// and says the rest went unread.
    #[test]
    fn a_bounded_font_census_reports_the_pages_it_read() {
        let Some(document) = crate::corpus::open_fixture("long.pdf") else {
            return;
        };
        let recorder = Arc::new(Recorder::default());
        let document = document.with_hooks(recorder.clone());
        let census = document.fonts(5).unwrap();
        assert_eq!((census.pages_checked, census.truncated), (5, true));
        assert_eq!(census.fonts.len(), 1, "{census:?}");
        assert_eq!(
            recorder.progress.lock().unwrap().clone(),
            (1..=5)
                .map(|page_number| PdfProgress::Page {
                    page_number,
                    page_count: 5,
                })
                .collect::<Vec<_>>()
        );
        let whole = document.fonts(usize::MAX).unwrap();
        assert_eq!((whole.pages_checked, whole.truncated), (120, false));
        assert_eq!(whole.fonts, census.fonts);
        let exact = document.fonts(120).unwrap();
        assert!(!exact.truncated, "120 pages fit a bound of 120");
        let none = document.fonts(0).unwrap();
        assert_eq!((none.pages_checked, none.truncated), (0, true));
        assert!(none.fonts.is_empty());
    }

    /// A Stop reaches the page walk inside `open` when the hooks are bound
    /// by `open_with_hooks`; `open` then `with_hooks` binds them after it.
    #[test]
    fn open_with_hooks_stops_the_open_page_walk() {
        let bytes = blank_pages(1000);
        if open(bytes.clone()).is_none() {
            return;
        }
        let recorder = Arc::new(Recorder {
            stop_after_pages: Some(3),
            ..Recorder::default()
        });
        assert_cancelled(
            PdfDocument::open_with_hooks(bytes, recorder.clone()),
            "open",
        );
        assert_eq!(recorder.pages_reported(), 3);
    }

    /// Verification renders are page work too: a Stop raised after a
    /// write's last page walk (its output's reopen, its field read-back)
    /// still ends the renders that measure `visible_in_render`, instead of
    /// rendering every touched page twice more.
    #[test]
    fn a_stop_after_the_last_page_walk_ends_the_verification_renders() {
        let dir = tempfile::tempdir().unwrap();
        let form = std::fs::read(crate::write::tests::acroform_fixture(dir.path(), true)).unwrap();
        if open(form.clone()).is_none() {
            return;
        }
        let texts = (1..=5)
            .map(|page| {
                crate::OverlayOp::Text(crate::OverlayText {
                    page,
                    x: 72.0,
                    y: 700.0,
                    text: "Stamped".to_string(),
                    size: 10.0,
                    align: crate::OverlayAlign::Left,
                })
            })
            .collect::<Vec<_>>();
        let fields = std::iter::once((
            "name".to_string(),
            crate::FieldValue::Text("Stopped".to_string()),
        ))
        .collect::<std::collections::BTreeMap<_, _>>();
        type Write = Box<dyn Fn(PdfDocument) -> Result<(), crate::PdfError>>;
        let writes: [(&str, Vec<u8>, Write); 2] = [
            (
                "overlay",
                blank_pages(5),
                Box::new(move |d| d.overlay(&texts).map(drop)),
            ),
            (
                "fill_form",
                form,
                Box::new(move |d| d.fill_form(&fields).map(drop)),
            ),
        ];
        for (what, bytes, write) in writes {
            let counting = Arc::new(Recorder::default());
            write(open(bytes.clone()).unwrap().with_hooks(counting.clone())).unwrap();
            let last_walk = counting.pages_reported();
            let stopping = Arc::new(Recorder {
                stop_after_pages: Some(last_walk),
                ..Recorder::default()
            });
            let document = open(bytes).unwrap().with_hooks(stopping.clone());
            assert_cancelled(write(document), what);
            assert_eq!(stopping.pages_reported(), last_walk, "{what}");
        }
    }

    fn rotate_twice() -> PdfTransaction {
        PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![
                PdfOperation::Rotate {
                    degrees: 90,
                    pages: None,
                },
                PdfOperation::Rotate {
                    degrees: 90,
                    pages: None,
                },
            ],
        }
    }

    /// A transaction asks before each edit and reports each edit it
    /// finished; a Stop between edits emits nothing.
    #[test]
    fn a_transaction_stops_between_edits_and_reports_each_one() {
        let Some(document) = open(blank_pages(2)) else {
            return;
        };
        let recorder = Arc::new(Recorder::default());
        let document = document.with_hooks(recorder.clone());
        let (output, receipt) = document.apply(&rotate_twice()).unwrap();
        assert_eq!(receipt.steps.len(), 2);
        assert_eq!(
            recorder.edits_reported(),
            vec![
                PdfProgress::Edit {
                    edit_number: 1,
                    edit_count: 2
                },
                PdfProgress::Edit {
                    edit_number: 2,
                    edit_count: 2
                },
            ]
        );
        // The output carries the source's hooks.
        let before = recorder.pages_reported();
        output.text_census().unwrap();
        assert_eq!(recorder.pages_reported(), before + 2);

        let stopping = Arc::new(Recorder {
            stop_after_edits: Some(1),
            ..Recorder::default()
        });
        let document = document.with_hooks(stopping.clone());
        assert_cancelled(document.apply(&rotate_twice()), "apply");
        assert_eq!(stopping.edits_reported().len(), 1);
    }

    /// `/NM`, `/CreationDate` and `/M` come from the host: two runs of the
    /// same annotate and fill on the same base stamp the same ids and dates,
    /// where the system clock and v4 uuids made every run differ.
    #[test]
    fn host_clock_and_ids_make_annotation_and_field_stamps_replay() {
        let dir = tempfile::tempdir().unwrap();
        let form = crate::write::tests::acroform_fixture(dir.path(), true);
        let Some(source) = open(std::fs::read(form).unwrap()) else {
            return;
        };
        let source = source.with_hooks(Arc::new(Recorder::default()));
        let note = || {
            vec![AnnotationOp::StickyNote(StickyNoteOp {
                page: 1,
                at: [400.0, 500.0],
                contents: "Replayed".to_string(),
                author: "Hooks".to_string(),
                color: [255, 220, 60],
            })]
        };
        let fields = std::iter::once((
            "name".to_string(),
            crate::FieldValue::Text("Replay".to_string()),
        ))
        .collect::<std::collections::BTreeMap<_, _>>();
        let run = || {
            let hooked = PdfDocument::open(source.bytes().unwrap().into_owned())
                .unwrap()
                .with_hooks(Arc::new(Recorder::default()));
            let (annotated, _) = hooked.annotate(&note()).unwrap();
            let (filled, _) = annotated.fill_form(&fields).unwrap();
            (
                filled.annotations().unwrap(),
                filled.bytes().unwrap().into_owned(),
            )
        };
        let (first, first_bytes) = run();
        let (second, second_bytes) = run();
        assert_eq!(first, second, "every stamp replays");
        // The bytes replay too, except the trailer /ID: PDFium's save mints
        // a fresh one that no hook reaches (measured 2026-09-29: the whole
        // file differs only there).
        let outside_trailer_id = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes).into_owned();
            let start = text.rfind("/ID").expect("a saved trailer has an /ID");
            let end = start + text[start..].find(']').unwrap();
            (text[..start].to_string(), text[end..].to_string())
        };
        assert!(
            outside_trailer_id(&first_bytes) == outside_trailer_id(&second_bytes),
            "the replayed bytes differ outside the trailer /ID"
        );
        eprintln!(
            "replay bytes identical including /ID: {}",
            first_bytes == second_bytes
        );
        let note = first
            .iter()
            .find(|annotation| annotation.contents.as_deref() == Some("Replayed"))
            .expect("the note");
        assert_eq!(note.id.as_deref(), Some("glasswork-fixed-1"));
        assert_eq!(note.created.as_deref(), Some(FIXED_PDF_DATE));
        assert_eq!(note.modified.as_deref(), Some(FIXED_PDF_DATE));
        let widget = first
            .iter()
            .find(|annotation| annotation.kind == crate::AnnotationKind::Widget)
            .expect("the filled widget");
        assert_eq!(
            widget.modified.as_deref(),
            Some(FIXED_PDF_DATE),
            "{first:?}"
        );
    }

    /// A Stop reaches verify's re-read of the supplied output, not only its
    /// replays. The supplied output has three pages, and no replay of the
    /// two-page base walks a document that long, so only the walk that
    /// opens the supplied output can report a three-page page and stop.
    #[test]
    fn a_stop_reaches_verifys_read_of_the_supplied_output() {
        struct StopOnWalkOf(usize, std::sync::atomic::AtomicBool);
        impl PdfHooks for StopOnWalkOf {
            fn is_cancelled(&self) -> bool {
                self.1.load(Ordering::SeqCst)
            }
            fn progress(&self, progress: PdfProgress) {
                if matches!(progress, PdfProgress::Page { page_count, .. } if page_count == self.0)
                {
                    self.1.store(true, Ordering::SeqCst);
                }
            }
        }
        let base = crate::testing::representative_document();
        let Some(document) = open(base.clone()) else {
            return;
        };
        assert_eq!(document.page_count(), 2);
        let transaction = PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![crate::testing::representative_edit(
                crate::PdfOperationKind::Rotate,
            )],
        };
        let supplied = blank_pages(3);
        let hooks = Arc::new(StopOnWalkOf(3, Default::default()));
        assert_cancelled(
            crate::verify_transaction_with_hooks(&base, &transaction, &supplied, hooks),
            "verify",
        );
        // Without a Stop, the same verify reads the output and refutes it.
        let report = crate::verify_transaction(&base, &transaction, &supplied).unwrap();
        assert_eq!(report.status, crate::PdfVerificationStatus::Failed);
        assert!(
            report
                .differences
                .iter()
                .any(|found| found.contains("3 page(s)")),
            "{report:?}"
        );
    }
}
