//! The pdfium-render fork's page-organization and choice-field patches,
//! exercised against the committed corpus with real PDFium and read back
//! through the core: `PdfPages::move_pages`, which must re-index the
//! crate's page cache, `PdfPage::form_field_select_option_at`, which
//! must commit a value and its appearance, and
//! `PdfPage::form_field_regenerate_appearance_at`, which must redraw only a
//! widget that has an appearance. `PdfPage::structure_elements`
//! is exercised through the core's `PdfDocument::structure` in
//! `structure.rs` and the corpus test below.
//!
//! These are primitives for later ops (page reorder, choice fill); no core
//! write calls them yet, so the tests drive the fork on a raw PDFium
//! document under the core's lock and hand the saved bytes to the core.

use crate::corpus::{fixture, open_fixture};
use crate::{operation_guard, PdfDocument, PdfErrorKind, PdfStructElement, PdfStructure};
use pdfium_render::prelude::{PdfDocument as PdfiumDocument, PdfPoints};

/// Runs `edit` on a raw PDFium parse of a corpus probe and returns the
/// saved bytes. The PDFium lock is held for exactly that span: a raw
/// document may only be touched under it, and a longer hold stalls the
/// growth-ratio perf tests running beside these, which time calls that
/// take the same lock (a whole-test hold failed
/// `large_pdf_open_grows_linearly_and_one_page_render_not_at_all` in two
/// of two parallel runs).
fn edit_raw(name: &str, edit: impl FnOnce(&mut PdfiumDocument<'static>)) -> Vec<u8> {
    edit_raw_bytes(fixture(name), edit)
}

/// [`edit_raw`] on bytes a test built.
fn edit_raw_bytes(bytes: Vec<u8>, edit: impl FnOnce(&mut PdfiumDocument<'static>)) -> Vec<u8> {
    let _guard = operation_guard();
    let mut document = crate::backend::open_bytes(bytes, None).unwrap();
    edit(&mut document);
    document.save_to_bytes().unwrap()
}

fn raw_page_text(document: &PdfiumDocument<'_>, index: i32) -> String {
    document.pages().get(index).unwrap().text().unwrap().all()
}

fn page_text(document: &PdfDocument, page_number: usize) -> String {
    document.text_layer(page_number).unwrap().text
}

/// Reversing pages 1-3 of `long.pdf` in place: the texts follow, a fresh
/// `get(0)` returns the moved page, and a page held across the move is
/// still deleted by its own position. pdfium-render deletes by the index
/// it cached when the page was loaded; without the re-index, the held
/// first page would delete whatever page now sits first (page 3).
#[test]
fn move_pages_reorders_in_place_and_reindexes_pages_held_across_the_move() {
    if open_fixture("long.pdf").is_none() {
        return;
    }
    let saved = edit_raw("long.pdf", |scratch| {
        let held_first = scratch.pages().get(0).unwrap();
        let held_fifth = scratch.pages().get(4).unwrap();
        scratch.pages_mut().move_pages(&[2, 1, 0], 0).unwrap();
        for (index, page) in [(0, 3), (1, 2), (2, 1), (3, 4)] {
            assert!(
                raw_page_text(scratch, index).contains(&format!("Long fixture page {page:03}")),
                "index {index} should hold page {page}"
            );
        }
        // A repeated get(0) after the move returns the moved page.
        assert!(raw_page_text(scratch, 0).contains("page 003"));
        held_first.delete().unwrap();
        // An untouched page keeps its index too.
        held_fifth.delete().unwrap();
        assert_eq!(scratch.pages().len(), 118);
    });
    let reordered = PdfDocument::open(saved).unwrap();
    assert_eq!(reordered.page_count(), 118);
    for (page_number, source_page) in [(1, 3), (2, 2), (3, 4), (4, 6), (118, 120)] {
        assert!(
            page_text(&reordered, page_number)
                .contains(&format!("Long fixture page {source_page:03}")),
            "page {page_number} should be source page {source_page}"
        );
    }
}

/// A move to a later position shifts the pages it passes back: `[0, 1]`
/// to 3 turns pages 1..7 into 3, 4, 5, 1, 2, 6, 7. Held pages that moved
/// forward, moved back and stayed each delete their own page afterwards.
///
/// The order is read on a second parse, not beside the held pages:
/// upstream's cache keeps one index-to-page entry per index, so loading a
/// page that is already held and dropping it erases the held page's entry,
/// and a later delete before it then leaves that page's index stale. That
/// is upstream behaviour with or without a move.
#[test]
fn move_pages_to_a_later_position_reindexes_moved_shifted_and_unmoved_pages() {
    if open_fixture("long.pdf").is_none() {
        return;
    }
    edit_raw("long.pdf", |plain| {
        plain.pages_mut().move_pages(&[0, 1], 3).unwrap();
        for (index, page) in [3, 4, 5, 1, 2, 6, 7].into_iter().enumerate() {
            assert!(
                raw_page_text(plain, index as i32)
                    .contains(&format!("Long fixture page {page:03}")),
                "index {index} should hold page {page}"
            );
        }
    });
    let saved = edit_raw("long.pdf", |scratch| {
        let held = [0, 4, 6].map(|index| scratch.pages().get(index).unwrap());
        scratch.pages_mut().move_pages(&[0, 1], 3).unwrap();
        for page in held {
            page.delete().unwrap();
        }
    });
    let reordered = PdfDocument::open(saved).unwrap();
    assert_eq!(reordered.page_count(), 117);
    for (page_number, source_page) in [(1, 3), (2, 4), (3, 2), (4, 6), (5, 8)] {
        assert!(
            page_text(&reordered, page_number)
                .contains(&format!("Long fixture page {source_page:03}")),
            "page {page_number} should be source page {source_page}"
        );
    }
}

/// Held pages that trade places: moving page 3 before page 2 while pages
/// 1-4 are held swaps two held pages' indices, and each held page then
/// deletes its own page. The cache keeps one reverse (index -> page) entry
/// per index, so a re-index that sets one page at its new index before the
/// other has left it erases the first page's entry; later deletes then
/// shift past that page and a delete removes the wrong page. Deleting all
/// four in index order goes wrong whichever of the two swapped pages the
/// cache happens to re-index first (its `HashMap` order varies by run).
#[test]
fn move_pages_reindexes_held_pages_that_trade_places() {
    if open_fixture("long.pdf").is_none() {
        return;
    }
    let saved = edit_raw("long.pdf", |scratch| {
        let held = [0, 1, 2, 3].map(|index| scratch.pages().get(index).unwrap());
        // No read beside the held pages: loading a held index again and
        // dropping it erases the held page's entry (upstream, see above).
        scratch.pages_mut().move_pages(&[2], 1).unwrap();
        for page in held {
            page.delete().unwrap();
        }
    });
    let reordered = PdfDocument::open(saved).unwrap();
    assert_eq!(reordered.page_count(), 116);
    for (page_number, source_page) in [(1, 5), (2, 6), (3, 7), (116, 120)] {
        assert!(
            page_text(&reordered, page_number)
                .contains(&format!("Long fixture page {source_page:03}")),
            "page {page_number} should be source page {source_page}"
        );
    }
}

/// A move keeps the catalog: the outline still targets the same page
/// objects, so each entry's page number follows its page.
#[test]
fn move_pages_keeps_the_outline_on_its_pages() {
    let Some(source) = open_fixture("outline-metadata.pdf") else {
        return;
    };
    let pages_before: Vec<_> = source
        .outline(10)
        .items
        .iter()
        .map(|item| item.page_number)
        .collect();
    assert_eq!(pages_before, vec![Some(1), Some(2), Some(3), None]);
    let saved = edit_raw("outline-metadata.pdf", |scratch| {
        scratch.pages_mut().move_pages(&[2, 1, 0], 0).unwrap();
    });
    let reordered = PdfDocument::open(saved).unwrap();
    let pages_after: Vec<_> = reordered
        .outline(10)
        .items
        .iter()
        .map(|item| item.page_number)
        .collect();
    assert_eq!(pages_after, vec![Some(3), Some(2), Some(1), None]);
    assert!(page_text(&reordered, 1).contains("Outline probe page 3"));
    assert!(page_text(&reordered, 3).contains("Outline probe page 1"));
}

/// PDFium refuses a duplicate index, an index out of range and a
/// destination past the last start position; the fork returns its error
/// and moves nothing.
#[test]
fn move_pages_refuses_what_pdfium_refuses_and_moves_nothing() {
    if open_fixture("outline-metadata.pdf").is_none() {
        return;
    }
    edit_raw("outline-metadata.pdf", |scratch| {
        for (indices, destination) in [(&[0, 0][..], 0), (&[3][..], 0), (&[0, 1][..], 2)] {
            assert!(
                scratch
                    .pages_mut()
                    .move_pages(indices, destination)
                    .is_err(),
                "{indices:?} to {destination}"
            );
        }
        for index in 0..3 {
            assert!(
                raw_page_text(scratch, index)
                    .contains(&format!("Outline probe page {}", index + 1)),
                "page {} moved",
                index + 1
            );
        }
    });
}

/// Pixels whose colour moved by at least 48 in any channel inside `rect`
/// (`[left, bottom, right, top]` in points) of two same-size renders of an
/// unrotated page `page_height` points tall.
fn changed_pixels_in(
    before: &image::RgbImage,
    after: &image::RgbImage,
    rect: [f32; 4],
    page_height: f32,
) -> usize {
    let scale = before.width() as f32 / 300.0;
    let [left, bottom, right, top] = rect;
    let x = (left * scale) as u32..(right * scale) as u32;
    let y = ((page_height - top) * scale) as u32..((page_height - bottom) * scale) as u32;
    y.flat_map(|y| x.clone().map(move |x| (x, y)))
        .filter(|&(x, y)| {
            before
                .get_pixel(x, y)
                .0
                .iter()
                .zip(after.get_pixel(x, y).0)
                .any(|(was, is)| was.abs_diff(is) >= 48)
        })
        .count()
}

fn render(document: &PdfDocument) -> image::RgbImage {
    image::load_from_memory(&document.render_page(1, 600).unwrap())
        .unwrap()
        .to_rgb8()
}

fn field_value(document: &PdfDocument, name: &str) -> (Option<String>, [f32; 4]) {
    let field = document
        .form_fields()
        .unwrap()
        .into_iter()
        .find(|field| field.name == name)
        .unwrap_or_else(|| panic!("no field {name}"));
    (field.value, field.rect)
}

/// Each `Plan` radio widget's read value, in widget order.
fn radio_values(document: &PdfDocument) -> Vec<Option<String>> {
    document
        .form_fields()
        .unwrap()
        .into_iter()
        .filter(|field| field.name == "Plan")
        .map(|field| field.value)
        .collect()
}

/// Selecting the combo box's second option writes `Green` that reads back
/// after save and reopen and draws new ink in the widget; the list box
/// takes its third option the same way. A refused index changes nothing,
/// and a point on no choice field selects nothing and says so.
#[test]
fn select_option_commits_a_choice_that_reads_back_and_draws() {
    let Some(source) = open_fixture("choice-form.pdf") else {
        return;
    };
    let (color, color_rect) = field_value(&source, "Color");
    let (size, size_rect) = field_value(&source, "Size");
    assert_eq!(
        (color.as_deref(), size.as_deref()),
        (Some("Red"), Some("Medium"))
    );
    let before = render(&source);
    let centre = |[left, bottom, right, top]: [f32; 4]| {
        (
            PdfPoints::new((left + right) / 2.0),
            PdfPoints::new((bottom + top) / 2.0),
        )
    };

    let saved = edit_raw("choice-form.pdf", |scratch| {
        let mut page = scratch.pages().get(0).unwrap();
        let (x, y) = centre(color_rect);
        assert!(
            page.form_field_select_option_at(x, y, 7).is_err(),
            "Color has three options"
        );
        assert!(page.form_field_select_option_at(x, y, 1).unwrap());
        let (x, y) = centre(size_rect);
        assert!(page.form_field_select_option_at(x, y, 2).unwrap());
        // The label "Plan" and a radio widget are no choice field.
        for (x, y) in [(40.0, 188.0), (128.0, 188.0)] {
            assert!(
                !page
                    .form_field_select_option_at(PdfPoints::new(x), PdfPoints::new(y), 0)
                    .unwrap(),
                "({x}, {y})"
            );
        }
    });

    let reopened = PdfDocument::open(saved).unwrap();
    assert_eq!(field_value(&reopened, "Color").0.as_deref(), Some("Green"));
    assert_eq!(field_value(&reopened, "Size").0.as_deref(), Some("Large"));
    assert_eq!(
        radio_values(&reopened),
        radio_values(&source),
        "no radio was clicked"
    );
    let after = render(&reopened);
    let color_ink = changed_pixels_in(&before, &after, color_rect, 400.0);
    let size_ink = changed_pixels_in(&before, &after, size_rect, 400.0);
    let radios_ink = changed_pixels_in(&before, &after, [120.0, 180.0, 256.0, 196.0], 400.0);
    eprintln!(
        "MEASURED select_option at 600 px: Color Red -> Green changed {color_ink} px in its \
         widget, Size Medium -> Large {size_ink} px, the radio row {radios_ink} px"
    );
    assert!(color_ink >= 20, "Red -> Green moved {color_ink} pixels");
    assert!(size_ink >= 20, "Medium -> Large moved {size_ink} pixels");
    assert_eq!(radios_ink, 0, "the radio row changed");
}

/// A multi-select list box is refused before anything is clicked: the
/// focusing click would also toggle the option under the point and leave
/// two values selected. The call answers `Ok(false)`, as for a point on no
/// choice field, and the saved value is unchanged.
#[test]
fn select_option_refuses_a_multi_select_list_box() {
    let bytes = crate::testing::assemble_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /NeedAppearances true \
         /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>"
            .to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [4 0 R] >>".to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Ch /Ff 2097152 /T (Toppings) \
         /Opt [(Cheese) (Olives) (Basil)] /V (Cheese) /DA (/Helv 12 Tf 0 g) \
         /Rect [120 230 270 300] /P 3 0 R /F 4 /MK << /BG [1 1 1] /BC [0 0 0] >> >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ]);
    let Some(source) = crate::testing::pdfium_or_skip(PdfDocument::open(bytes.clone()), "open")
    else {
        return;
    };
    let (value, [left, bottom, right, top]) = field_value(&source, "Toppings");
    assert_eq!(value.as_deref(), Some("Cheese"));
    let saved = edit_raw_bytes(bytes, |scratch| {
        let mut page = scratch.pages().get(0).unwrap();
        let (x, y) = (
            PdfPoints::new((left + right) / 2.0),
            PdfPoints::new((bottom + top) / 2.0),
        );
        assert!(!page.form_field_select_option_at(x, y, 1).unwrap());
    });
    let reopened = PdfDocument::open(saved).unwrap();
    assert_eq!(
        field_value(&reopened, "Toppings").0.as_deref(),
        Some("Cheese")
    );
}

/// A text widget that carries an appearance gets it regenerated for its new
/// value: `Ok(true)`. A point on no widget, a widget named otherwise than
/// asked, and a widget with no appearance answer `Ok(false)` and open no
/// form-fill page view, so an AP-less widget is left for the viewer to draw
/// from `/V`.
#[test]
fn regenerate_appearance_at_redraws_a_stale_widget_and_skips_an_ap_less_one() {
    let Some(form) = open_fixture("filled-form.pdf") else {
        return;
    };
    let centre = |[left, bottom, right, top]: [f32; 4]| {
        (
            PdfPoints::new((left + right) / 2.0),
            PdfPoints::new((bottom + top) / 2.0),
        )
    };
    let (_, name_rect) = field_value(&form, "Name");
    let saved = edit_raw("filled-form.pdf", |scratch| {
        let mut page = scratch.pages().get(0).unwrap();
        {
            let annotations = page.annotations();
            let mut widget = annotations.get(0).unwrap();
            let Some(pdfium_render::prelude::PdfFormField::Text(text)) = widget.as_form_field_mut()
            else {
                panic!("filled-form's first annotation is the Name text field");
            };
            text.set_value("Fork refill").unwrap();
        }
        let (x, y) = centre(name_rect);
        assert!(!page
            .form_field_regenerate_appearance_at(x, y, "Other")
            .unwrap());
        assert!(page
            .form_field_regenerate_appearance_at(x, y, "Name")
            .unwrap());
        assert!(!page
            .form_field_regenerate_appearance_at(PdfPoints::new(5.0), PdfPoints::new(5.0), "Name")
            .unwrap());
    });
    let refilled = PdfDocument::open(saved).unwrap();
    assert_eq!(
        field_value(&refilled, "Name").0.as_deref(),
        Some("Fork refill")
    );

    let choices = open_fixture("choice-form.pdf").unwrap();
    let (_, color_rect) = field_value(&choices, "Color");
    let saved = edit_raw("choice-form.pdf", |scratch| {
        let mut page = scratch.pages().get(0).unwrap();
        let (x, y) = centre(color_rect);
        assert!(!page
            .form_field_regenerate_appearance_at(x, y, "Color")
            .unwrap());
    });
    let color = PdfDocument::open(saved)
        .unwrap()
        .annotations()
        .unwrap()
        .into_iter()
        .find(|annotation| annotation.rect == color_rect)
        .expect("the Color widget");
    assert!(!color.has_appearance, "{color:?}");
}

/// The tagged probe's structure tree, pre-order with depths, and each
/// element's entries; a cap reports truncation; an untagged document and a
/// page out of range answer honestly.
#[test]
fn corpus_tagged_structure_reads_elements_with_depth_and_alt_text() {
    let Some(document) = open_fixture("tagged.pdf") else {
        return;
    };
    let element = |element_type: &str, depth, marked_content_ids: Vec<i32>| PdfStructElement {
        depth,
        element_type: element_type.to_string(),
        title: None,
        alt_text: None,
        actual_text: None,
        lang: None,
        id: None,
        marked_content_ids,
    };
    let expected = vec![
        element("Document", 0, Vec::new()),
        PdfStructElement {
            title: Some("Heading title".into()),
            id: Some("heading-1".into()),
            ..element("H1", 1, vec![0])
        },
        PdfStructElement {
            actual_text: Some("Tagged paragraph text.".into()),
            lang: Some("en-GB".into()),
            ..element("P", 1, vec![1])
        },
        PdfStructElement {
            alt_text: Some("A blue rectangle".into()),
            ..element("Figure", 1, vec![2])
        },
    ];
    assert_eq!(
        document.structure(1, 100).unwrap(),
        PdfStructure {
            tagged: true,
            elements: expected.clone(),
            truncated: false,
        }
    );
    assert!(
        !document.structure(1, 4).unwrap().truncated,
        "four elements fit a cap of four"
    );
    assert_eq!(
        document.structure(1, 2).unwrap(),
        PdfStructure {
            tagged: true,
            elements: expected[..2].to_vec(),
            truncated: true,
        }
    );
    let error = document.structure(2, 10).unwrap_err();
    assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");

    let untagged = open_fixture("long.pdf").unwrap();
    assert_eq!(
        untagged.structure(1, 10).unwrap(),
        PdfStructure {
            tagged: false,
            elements: Vec::new(),
            truncated: false,
        }
    );
}
