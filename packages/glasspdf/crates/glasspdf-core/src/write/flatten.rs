use std::collections::BTreeSet;

use super::*;

// ---------------------------------------------------------------------------
// Flatten
// ---------------------------------------------------------------------------
//
// Flattening bakes a page's form fields and annotations into its content,
// through PDFium's own `FPDFPage_Flatten` (pdfium-render's default
// `PdfPage::flatten`, `FLAT_PRINT`). pdfium-render's non-default `flatten`
// feature, which upstream issue #140 recommends over it, does not compile in
// 0.9.1: its body is `unimplemented!()` behind a function the page never
// imports (measured 2026-09-30). Three measured traps shape the write:
//
// - `FPDFPage_Flatten` bakes the `/AP` streams the file carries. A form under
//   NeedAppearances keeps stale appearances (a filled value lives in `/V`
//   only), and a note may have none, so the baked page lost the value or the
//   note (filled-form.pdf: 1,083 pixels at 600 px; linked-annotated.pdf's
//   note: 1,327). Rendering the page once with form data first makes PDFium
//   generate those appearances in memory, and the flattened render then
//   matched the source on every corpus probe and the IRS W-9. It also draws
//   a widget that has a value and no `/AP` on a form without
//   NeedAppearances, which the first design expected to vanish: a text
//   value and a checkbox tick both bake.
// - pdfium-render reloads the page in place after flattening but leaves its
//   annotation, object, link and boundary collections on the closed page
//   handle: reading the page's annotations afterwards crashed the process
//   (SIGBUS on choice-form.pdf, SIGSEGV on linked-annotated.pdf). The page is
//   dropped the moment the call returns and never touched again.
// - `FPDFPage_Flatten` removes the page's whole `/Annots`, baked or not:
//   links, pop-ups and hidden or non-printing annotations are gone. It also
//   drops the flattened fields from the AcroForm's `/Fields`, and the
//   `/AcroForm` itself once none remain. The report lists every annotation
//   that left, and verification reads each page back and renders it.

const FLATTEN_NOTE: &str = "Flattening bakes each flattened page's form fields and annotations \
     into its content through PDFium (FPDFPage_Flatten), after rendering the page once with form \
     data so PDFium draws current appearances. Values are no longer editable. The page's whole \
     /Annots goes: links stop working, and pop-ups, hidden and non-printing annotations vanish \
     undrawn (annotations_flattened lists all of them). Flattened fields leave the AcroForm; an \
     /XFA packet stays (see warnings). Not redaction: flattened text stays extractable. \
     pages_checked is measured: each page is read back from the saved bytes and rendered \
     against the source.";

/// What flattening pages did, read back from the saved bytes.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FlattenReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    /// The pages flattened, as given; `None` is every page.
    pub pages: Option<Vec<u32>>,
    /// Fields with a widget on a flattened page, by name, once each, in
    /// page order: no longer editable. Every widget of each sat on a
    /// flattened page (a field with widgets on pages both flattened and not
    /// is refused), and `pages_checked` reads those pages back with no
    /// annotation left. A printable widget's value is page content now; one
    /// without the Print flag vanishes undrawn, and its page's
    /// `pixels_lost` counts it.
    pub fields_flattened: Vec<String>,
    /// Every annotation other than a widget that left a flattened page, as
    /// the source listed it. A printable one with an appearance is page
    /// content now; a link no longer works, and a pop-up, hidden or
    /// non-printing annotation is gone undrawn.
    pub annotations_flattened: Vec<AnnotationInfo>,
    /// Each flattened page, read back and rendered against the source.
    pub pages_checked: Vec<FlattenedPage>,
    /// What the output's form still carries that flattening did not touch.
    pub warnings: Vec<String>,
    pub note: &'static str,
}

/// One flattened page, measured on the saved bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FlattenedPage {
    pub page: u32,
    /// Annotations (widgets included) the saved page still lists.
    pub annotations_left: usize,
    /// Pixels of the source render (with form data) that got lighter by at
    /// least 48 in any channel in the output's: ink that vanished instead of
    /// becoming page content. `None` when the two render at different sizes.
    pub pixels_lost: Option<usize>,
    /// Pixels that got darker by as much: ink the flattened page adds. A
    /// disclosure, not a failure: a widget's `/AP` can draw a border
    /// heavier than the form-fill renderer does (the W-9's checkboxes: 225
    /// pixels at 600 px).
    pub pixels_gained: Option<usize>,
    /// No annotation left, and fewer than 6 pixels lost.
    pub as_expected: bool,
}

impl PdfDocument {
    /// Bake the form fields and annotations of `pages` (every page when
    /// `None`) into page content, into a new document. Refuses pages that
    /// carry nothing to flatten, and a field with widgets on pages both
    /// listed and not; needs the modify-contents and annotate permissions.
    /// The receipt's `pages_checked` says whether anything drawn was lost.
    pub fn flatten(&self, pages: Option<&[u32]>) -> Result<(PdfDocument, FlattenReport), PdfError> {
        let _pdfium_guard = backend::operation_guard();
        self.ensure_rewrite_allowed()?;
        self.ensure_permitted("flatten", PdfWritePermission::ModifyContents)?;
        self.ensure_permitted("flatten", PdfWritePermission::Annotate)?;
        let targeted = optional_page_list("flatten", pages, self.page_count())?;
        let hooks = self.hooks();
        let listed = collect_annotations(self.inner(), hooks.as_ref())?;
        let all_fields = self.form_fields()?;
        if !listed.iter().any(|info| targeted.contains(&info.page)) {
            return Err(PdfError::invalid(format!(
                "flatten: page(s) {:?} carry no form field or annotation; there is nothing to \
                 flatten. Nothing was written.",
                targeted.iter().collect::<Vec<_>>()
            )));
        }
        refuse_split_fields(&all_fields, &targeted)?;
        let fields: Vec<FormFieldInfo> = all_fields
            .into_iter()
            .filter(|field| targeted.contains(&field.page))
            .collect();

        let scratch = self.scratch()?;
        for &page_number in &targeted {
            crate::hooks::check_cancelled(hooks.as_ref())?;
            let index = page_index(page_number, scratch.pages().len())?;
            let mut page = scratch.pages().get(index).map_err(|error| {
                PdfError::backend(format!("Could not open page {page_number}: {error}"))
            })?;
            super::pdfium::check_render_budget(
                page_number as usize,
                page.width().value,
                page.height().value,
                VERIFY_RENDER_WIDTH_PX as u32,
                VERIFY_RENDER_REMEDY,
            )?;
            // PDFium generates the appearances it draws, in memory, where
            // the flatten then finds them.
            page.render_with_config(&verify_render_config())
                .map_err(|error| {
                    PdfError::backend(format!("Could not render page {page_number}: {error}"))
                })?;
            let flattened = page.flatten();
            // pdfium-render leaves the page's collections on the handle the
            // flatten closed: drop the page before anything can read them.
            drop(page);
            flattened.map_err(|error| {
                PdfError::backend(format!("Could not flatten page {page_number}: {error}"))
            })?;
        }
        let output = save_as_document(&scratch, hooks, self.password())?;
        drop(scratch);

        let mut fields_flattened: Vec<String> = Vec::new();
        for field in &fields {
            if !fields_flattened.contains(&field.name) {
                fields_flattened.push(field.name.clone());
            }
        }
        let annotations_flattened = listed
            .into_iter()
            .filter(|info| targeted.contains(&info.page) && info.kind != AnnotationKind::Widget)
            .collect();
        let pages_checked = self.check_flattened(&output, &targeted)?;
        let warnings = match output.form_traits().xfa {
            crate::PdfXfa::None => Vec::new(),
            crate::PdfXfa::Hybrid | crate::PdfXfa::Full => vec![
                "The output keeps the form's /XFA packet, which flattening does not touch: an \
                 XFA-aware viewer (Adobe Acrobat/Reader) may still show XFA fields. GlassPDF did \
                 not verify what such a viewer draws."
                    .to_string(),
            ],
        };
        let report = FlattenReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            pages: pages.map(<[u32]>::to_vec),
            fields_flattened,
            annotations_flattened,
            pages_checked,
            warnings,
            note: FLATTEN_NOTE,
        };
        Ok((output, report))
    }

    /// Each of `pages` of `output`, a document that claims to be this one
    /// with those pages flattened: the annotations it still lists, and its
    /// render against this document's (a fresh parse, so this handle is not
    /// rendered). Reads `output`'s listing before rendering it.
    pub(crate) fn check_flattened(
        &self,
        output: &PdfDocument,
        pages: &BTreeSet<u32>,
    ) -> Result<Vec<FlattenedPage>, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        let hooks = self.hooks().as_ref();
        let left = collect_annotations(output.inner(), hooks)?;
        let baseline = self.scratch()?;
        let mut checked = Vec::with_capacity(pages.len());
        for &page in pages {
            crate::hooks::check_cancelled(hooks)?;
            let index = page_index(page, output.inner().pages().len())?;
            let annotations_left = left.iter().filter(|info| info.page == page).count();
            let moved = page_ink_moved(&baseline, output.inner(), index)?;
            let pixels_lost = moved.map(|(lost, _)| lost);
            checked.push(FlattenedPage {
                page,
                annotations_left,
                pixels_lost,
                pixels_gained: moved.map(|(_, gained)| gained),
                as_expected: annotations_left == 0
                    && pixels_lost.is_some_and(|lost| lost < MIN_COLOR_PIXELS),
            });
        }
        Ok(checked)
    }
}

/// Refuse to flatten some of a field's pages and not the others: the baked
/// copy and the live widget could then disagree, and the preservation check
/// could not tell a changed value from a removed widget.
fn refuse_split_fields(fields: &[FormFieldInfo], targeted: &BTreeSet<u32>) -> Result<(), PdfError> {
    let mut split: Vec<String> = Vec::new();
    for field in fields.iter().filter(|field| targeted.contains(&field.page)) {
        let pages: BTreeSet<u32> = fields
            .iter()
            .filter(|other| other.name == field.name)
            .map(|other| other.page)
            .collect();
        let problem = format!("{:?} (pages {:?})", field.name, Vec::from_iter(&pages));
        if !pages.is_subset(targeted) && !split.contains(&problem) {
            split.push(problem);
        }
    }
    if split.is_empty() {
        return Ok(());
    }
    Err(PdfError::invalid(format!(
        "flatten: field(s) {} have widgets on pages both flattened and not; flattening \
         page(s) {:?} would bake one copy of the value and leave another editable. Flatten \
         all of a field's pages together. Nothing was written.",
        split.join(", "),
        Vec::from_iter(targeted)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::open_fixture;
    use crate::testing::{assemble_pdf, pdfium_or_skip};

    fn text_value(value: &str) -> FieldValue {
        FieldValue::Text(value.to_string())
    }

    fn page_text(document: &PdfDocument, page: usize) -> String {
        document.text_layer(page).unwrap().text
    }

    /// The fill-then-flatten workflow on filled-form.pdf, a form under
    /// NeedAppearances whose stored /AP predates any fill: the filled value
    /// becomes page text, the page lists no field or annotation, and its
    /// render keeps every pixel the source drew.
    #[test]
    fn a_filled_form_flattens_into_page_content_with_nothing_lost() {
        let Some(source) = open_fixture("filled-form.pdf") else {
            return;
        };
        let values = BTreeMap::from([("Name".to_string(), text_value("Jonathan Cornish"))]);
        let (filled, _) = source.fill_form(&values).unwrap();
        let (flat, report) = filled.flatten(None).unwrap();
        assert!(flat.form_fields().unwrap().is_empty());
        assert!(flat.annotations().unwrap().is_empty());
        assert!(
            page_text(&flat, 1).contains("Jonathan Cornish"),
            "{report:?}"
        );
        assert_eq!(report.fields_flattened, ["Name"]);
        assert!(report.annotations_flattened.is_empty(), "{report:?}");
        assert!(report.warnings.is_empty(), "{report:?}");
        let [page] = report.pages_checked.as_slice() else {
            panic!("{report:?}");
        };
        eprintln!("MEASURED flatten filled-form.pdf after a fill: {page:?}");
        assert!(page.as_expected && page.annotations_left == 0, "{page:?}");
        assert!(page.pixels_lost.is_some_and(|lost| lost < 6), "{page:?}");
        // The source handle is untouched.
        assert_eq!(filled.form_fields().unwrap().len(), 1);
    }

    /// In one transaction: choose Green, Large and Plan option 1, then
    /// flatten. The receipt passes, the preservation check leaves the
    /// flattened fields out, and the chosen values are page content.
    #[test]
    fn a_transaction_fills_choices_and_a_radio_group_then_flattens() {
        let Some(source) = open_fixture("choice-form.pdf") else {
            return;
        };
        let transaction = crate::PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![
                crate::PdfOperation::FillForm {
                    fields: BTreeMap::from([
                        (
                            "Color".to_string(),
                            FieldValue::Choice {
                                choice: "Green".into(),
                            },
                        ),
                        (
                            "Plan".to_string(),
                            FieldValue::GroupOption { group_option: 1 },
                        ),
                    ]),
                },
                crate::PdfOperation::Flatten { pages: None },
            ],
        };
        let (flat, receipt) = source.apply(&transaction).unwrap();
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        assert!(receipt.preservation.form_values_changed.is_empty());
        let crate::PdfOperationOutcome::Flatten(report) = &receipt.steps[1] else {
            panic!("{receipt:?}");
        };
        assert_eq!(report.fields_flattened, ["Color", "Size", "Plan"]);
        eprintln!(
            "MEASURED flatten choice-form.pdf after a fill: {:?}",
            report.pages_checked
        );
        assert!(flat.form_fields().unwrap().is_empty());
        let text = page_text(&flat, 1);
        assert!(text.contains("Green") && text.contains("Medium"), "{text}");
        assert!(!text.contains("Red"), "the old choice is gone: {text}");
    }

    /// linked-annotated.pdf: the note without an /AP is drawn into the page
    /// (the pre-render generates its appearance), both links stop being
    /// links, and every annotation that left is listed.
    #[test]
    fn flattening_lists_every_annotation_that_left_and_links_stop_working() {
        let Some(source) = open_fixture("linked-annotated.pdf") else {
            return;
        };
        let before = source.annotations().unwrap();
        let (flat, report) = source.flatten(Some(&[1])).unwrap();
        let listed = |infos: &[AnnotationInfo]| {
            infos
                .iter()
                .filter(|info| info.page == 1)
                .map(|info| (info.kind, info.id.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(listed(&report.annotations_flattened), listed(&before));
        assert!(report
            .annotations_flattened
            .iter()
            .any(|info| info.kind == AnnotationKind::Link));
        assert!(flat.page_content(1).unwrap().links.is_empty());
        // Page 2 of this probe carries none.
        assert!(flat.annotations().unwrap().is_empty());
        eprintln!(
            "MEASURED flatten linked-annotated.pdf page 1: {:?}",
            report.pages_checked
        );
        assert!(report.pages_checked[0].as_expected, "{report:?}");
        assert!(report.fields_flattened.is_empty());
    }

    /// Flattening page 1 of the representative document leaves page 2's
    /// link and note listed and working.
    #[test]
    fn flattening_one_page_keeps_the_other_pages_annotations() {
        let Some(source) = pdfium_or_skip(
            PdfDocument::open(crate::testing::representative_document()),
            "open",
        ) else {
            return;
        };
        let page_two = |document: &PdfDocument| {
            document
                .annotations()
                .unwrap()
                .into_iter()
                .filter(|info| info.page == 2)
                .map(|info| (info.kind, info.id))
                .collect::<Vec<_>>()
        };
        let (flat, report) = source.flatten(Some(&[1])).unwrap();
        assert_eq!(page_two(&flat), page_two(&source));
        assert_eq!(page_two(&flat).len(), 2);
        assert_eq!(flat.page_content(2).unwrap().links.len(), 1);
        assert_eq!(report.fields_flattened, ["name", "agree"]);
        assert!(flat.form_fields().unwrap().is_empty());
    }

    /// The real IRS W-9: every page flattens with nothing lost, its 23
    /// fields leave, and the XFA packet it keeps is disclosed.
    #[test]
    fn the_real_w9_flattens_with_nothing_lost_and_discloses_its_xfa() {
        let bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/real/fw9.pdf"),
        )
        .unwrap();
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let (flat, report) = source.flatten(None).unwrap();
        assert_eq!(
            report.fields_flattened.len(),
            23,
            "{:?}",
            report.fields_flattened
        );
        assert!(flat.form_fields().unwrap().is_empty());
        eprintln!("MEASURED flatten fw9.pdf: {:?}", report.pages_checked);
        assert!(
            report.pages_checked.iter().all(|page| page.as_expected),
            "{:?}",
            report.pages_checked
        );
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert!(report.warnings[0].contains("/XFA"));
    }

    /// Widgets that hold a value but carry no /AP, on a form that does not
    /// set NeedAppearances: PDFium's pre-render draws them, so the text
    /// value and the checkbox tick both become page content.
    #[test]
    fn values_without_an_appearance_are_drawn_and_baked() {
        let bytes = assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 6 0 R] \
             /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>"
                .to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [4 0 R 6 0 R] >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Name) /V (Kept value) \
             /DA (/Helv 12 Tf 0 g) /Rect [30 280 270 310] /P 3 0 R /F 4 >>"
                .to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Btn /T (Ticked) /V /Yes /AS /Yes \
             /Rect [30 200 50 220] /P 3 0 R /F 4 >>"
                .to_string(),
        ]);
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let (flat, report) = source.flatten(None).unwrap();
        assert_eq!(report.fields_flattened, ["Name", "Ticked"]);
        assert!(page_text(&flat, 1).contains("Kept value"), "{report:?}");
        let [page] = report.pages_checked.as_slice() else {
            panic!("{report:?}");
        };
        eprintln!("MEASURED flatten of widgets without /AP: {page:?}");
        assert!(page.as_expected, "{page:?}");
        // The tick is ink in the flattened page, where no field is left.
        let blank = PdfDocument::open(assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>".to_string(),
        ]))
        .unwrap();
        let _guard = backend::operation_guard();
        let (lost, gained) = page_ink_moved(blank.inner(), flat.inner(), 0)
            .unwrap()
            .unwrap();
        assert_eq!(lost, 0);
        assert!(gained > 100, "the value and the tick draw: {gained} pixels");
    }

    /// A field with a widget on each of two pages: flattening one page
    /// would leave the other widget editable beside a baked copy, so it is
    /// refused naming both pages. Flattening both reports the field once,
    /// gone from the output, with each page checked.
    #[test]
    fn a_field_split_across_pages_flattens_whole_or_not_at_all() {
        let bytes = super::super::tests::two_page_text_field();
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let error = source.flatten(Some(&[1])).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(
            error.message.contains("\"Name\" (pages [1, 2])")
                && error.message.contains("Nothing was written"),
            "{error}"
        );
        for pages in [None, Some(&[1, 2][..])] {
            let (flat, report) = source.flatten(pages).unwrap();
            assert_eq!(report.fields_flattened, ["Name"], "{report:?}");
            assert!(flat.form_fields().unwrap().is_empty());
            assert_eq!(report.pages_checked.len(), 2, "{report:?}");
            assert!(
                report.pages_checked.iter().all(|page| page.as_expected),
                "{report:?}"
            );
            assert!(page_text(&flat, 2).contains("Ada Lovelace"), "{report:?}");
        }
    }

    /// FLAT_PRINT bakes only printable annotations but removes the page's
    /// whole /Annots: a text field without the Print flag leaves the page
    /// undrawn. The field is gone, and the page fails its check on the ink
    /// its value lost.
    #[test]
    fn a_field_that_does_not_print_vanishes_and_fails_its_page() {
        let bytes = assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /NeedAppearances true \
             /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>"
                .to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [4 0 R] >>".to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Screen only) /V (Not printed) \
             /DA (/Helv 12 Tf 0 g) /Rect [30 280 270 310] /P 3 0 R /F 0 >>"
                .to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ]);
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let (flat, report) = source.flatten(None).unwrap();
        assert!(flat.form_fields().unwrap().is_empty(), "{report:?}");
        assert!(!page_text(&flat, 1).contains("Not printed"), "{report:?}");
        assert_eq!(report.fields_flattened, ["Screen only"]);
        let [page] = report.pages_checked.as_slice() else {
            panic!("{report:?}");
        };
        eprintln!("MEASURED flatten of a field without the Print flag: {page:?}");
        assert_eq!(page.annotations_left, 0, "{page:?}");
        assert!(page.pixels_lost.is_some_and(|lost| lost >= 6), "{page:?}");
        assert!(!page.as_expected, "{page:?}");
    }

    /// A page with nothing on it, a page out of range and a page listed
    /// twice are the request's fault.
    #[test]
    fn flatten_refuses_what_it_cannot_do() {
        let Some(source) = open_fixture("linked-annotated.pdf") else {
            return;
        };
        let long = open_fixture("long.pdf").unwrap();
        for (document, pages, expected) in [
            (&long, Some(&[1][..]), "carry no form field or annotation"),
            (&source, Some(&[3][..]), "page 3 is out of range"),
            (&source, Some(&[1, 1][..]), "page 1 is listed twice"),
        ] {
            let error = document.flatten(pages).unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(error.message.contains(expected), "{expected}: {error}");
        }
    }
}
