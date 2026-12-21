//! Structure reads: the outline (bookmarks), the `/Info` metadata and a
//! page's tagged structure tree. Each is bounded or small by construction:
//! the outline and structure walks stop at the caller's cap and never
//! revisit an entry, so a cyclic chain in a hostile file ends instead of
//! looping.

use std::collections::HashSet;

use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use super::pdfium::page_at;
use super::PdfError;

/// One outline (bookmark) entry, in the order a viewer's outline panel
/// lists it: depth first, parents before their children.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfOutlineItem {
    /// `/Title`, empty when the entry has none.
    pub title: String,
    /// 0 for a top-level entry, 1 for its children, and so on.
    pub depth: usize,
    /// The page the entry's destination, or its GoTo action's, targets.
    /// `None` when it targets no page in this document: no destination, a
    /// URI or other action, or a destination PDFium cannot resolve.
    pub page_number: Option<usize>,
}

/// The document outline, at most the caller's `max_items` entries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfOutline {
    pub items: Vec<PdfOutlineItem>,
    /// The outline has entries past `max_items` that are not listed.
    pub truncated: bool,
}

/// The `/Info` dictionary's standard entries, as PDFium decodes them; an
/// absent key is `None`. Dates are the raw PDF date strings
/// (`D:YYYYMMDDHHmmSSOHH'mm`), not parsed: a malformed date stays visible
/// as written. XMP metadata is not read.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfMetadataInfo {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub creation_date: Option<String>,
    pub modification_date: Option<String>,
}

/// The outline, depth first, up to `max_items` entries. Each entry is
/// listed once: a malformed `/First` or `/Next` that leads back to an entry
/// already listed ends that chain, so a cyclic outline terminates. The
/// stack holds one pending sibling per level, so memory grows with the
/// outline's depth, never with a hostile file's length.
pub(super) fn outline_of(document: &PdfDocument<'_>, max_items: usize) -> PdfOutline {
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    // (the next entry to visit at this depth, the depth)
    let mut stack = vec![(document.bookmarks().root(), 0)];
    while let Some((next, depth)) = stack.pop() {
        let Some(bookmark) = next else {
            continue;
        };
        if !seen.insert(bookmark.clone()) {
            continue;
        }
        if items.len() == max_items {
            return PdfOutline {
                items,
                truncated: true,
            };
        }
        items.push(PdfOutlineItem {
            title: bookmark.title().unwrap_or_default(),
            depth,
            page_number: bookmark
                .destination()
                .and_then(|destination| destination.page_index().ok())
                .and_then(|index| usize::try_from(index).ok())
                .map(|index| index + 1),
        });
        // The children first, then the rest of this level.
        stack.push((bookmark.next_sibling(), depth));
        stack.push((bookmark.first_child(), depth + 1));
    }
    PdfOutline {
        items,
        truncated: false,
    }
}

pub(super) fn metadata_of(document: &PdfDocument<'_>) -> PdfMetadataInfo {
    let metadata = document.metadata();
    let read = |tag| metadata.get(tag).map(|tag| tag.value().to_string());
    PdfMetadataInfo {
        title: read(PdfDocumentMetadataTagType::Title),
        author: read(PdfDocumentMetadataTagType::Author),
        subject: read(PdfDocumentMetadataTagType::Subject),
        keywords: read(PdfDocumentMetadataTagType::Keywords),
        creator: read(PdfDocumentMetadataTagType::Creator),
        producer: read(PdfDocumentMetadataTagType::Producer),
        creation_date: read(PdfDocumentMetadataTagType::CreationDate),
        modification_date: read(PdfDocumentMetadataTagType::ModificationDate),
    }
}

/// One element of a page's tagged structure tree (PDF 32000-1:2008 §14.7),
/// the semantic layer a screen reader follows: headings, paragraphs,
/// figures and their alternate descriptions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfStructElement {
    /// 0 for a child of the structure tree root, 1 for its children, and
    /// so on.
    pub depth: usize,
    /// The structure type (`/S`) after the document's `/RoleMap`, such as
    /// `H1`, `P` or `Figure`; empty when the element has none.
    pub element_type: String,
    /// `/T`.
    pub title: Option<String>,
    /// `/Alt`: the description read in place of a figure.
    pub alt_text: Option<String>,
    /// `/ActualText`: the text that replaces the element's content.
    pub actual_text: Option<String>,
    /// `/Lang`.
    pub lang: Option<String>,
    /// `/ID`.
    pub id: Option<String>,
    /// The marked-content ids (`/MCID`) of this page's content that the
    /// element owns directly: the `BDC` sequences it tags.
    pub marked_content_ids: Vec<i32>,
}

/// One page's part of the tagged structure tree, pre-order (each element
/// before its children), at most the caller's `max_elements` elements.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfStructure {
    /// The catalog's `/MarkInfo` has `/Marked true`. PDFium reads no
    /// structure tree otherwise, so an untagged document lists no elements
    /// even when it carries a `/StructTreeRoot`.
    pub tagged: bool,
    pub elements: Vec<PdfStructElement>,
    /// The page has elements past `max_elements` that are not listed.
    pub truncated: bool,
}

/// Page `page_number`'s structure elements, through GlassWork's
/// pdfium-render patch `PdfPage::structure_elements`, which lists each
/// element once and closes the tree before returning. It is asked for one
/// element more than the cap: that element's presence is what `truncated`
/// reports.
pub(super) fn structure_of(
    document: &PdfDocument<'_>,
    page_number: usize,
    max_elements: usize,
) -> Result<PdfStructure, PdfError> {
    let page = page_at(document, page_number)?;
    let (tagged, mut elements) = page
        .structure_elements(max_elements.saturating_add(1))
        .map_err(|error| {
            PdfError::backend(format!(
                "Could not read the structure tree of page {page_number}: {error}"
            ))
        })?;
    let truncated = elements.len() > max_elements;
    elements.truncate(max_elements);
    Ok(PdfStructure {
        tagged,
        elements: elements
            .into_iter()
            .map(|element| PdfStructElement {
                depth: element.depth,
                element_type: element.element_type,
                title: element.title,
                alt_text: element.alt_text,
                actual_text: element.actual_text,
                lang: element.lang,
                id: element.id,
                marked_content_ids: element.marked_content_ids,
            })
            .collect(),
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use crate::testing::{assemble_pdf, pdfium_or_skip, stream};
    use crate::{PdfDocument, PdfOutline, PdfOutlineItem};

    /// A one-page document with a structure tree: object 5 is a `Sect`
    /// whose kids are `section_kids`, object 6 a `P` owning MCID 0, and the
    /// catalog carries `mark_info`.
    fn with_structure(mark_info: &str, section_kids: &str) -> Vec<u8> {
        assemble_pdf(&[
            format!("<< /Type /Catalog /Pages 2 0 R {mark_info} /StructTreeRoot 4 0 R >>"),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 8 0 R \
             /StructParents 0 >>"
                .to_string(),
            "<< /Type /StructTreeRoot /K [5 0 R] /ParentTree 7 0 R >>".to_string(),
            format!("<< /Type /StructElem /S /Sect /P 4 0 R /K {section_kids} >>"),
            "<< /Type /StructElem /S /P /P 5 0 R /Pg 3 0 R /K 0 >>".to_string(),
            "<< /Nums [0 [6 0 R]] >>".to_string(),
            stream("/P << /MCID 0 >> BDC 0 0 1 rg 10 10 50 50 re f EMC"),
        ])
    }

    /// A kid listed twice is still one element: the walk lists each element
    /// once, so a hostile `/K` that repeats its kids cannot multiply the
    /// listing (nested repeats would otherwise grow it exponentially).
    #[test]
    fn a_repeated_structure_kid_is_listed_once() {
        let bytes = with_structure("/MarkInfo << /Marked true >>", "[6 0 R 6 0 R]");
        let Some(document) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let structure = document.structure(1, 100).unwrap();
        let listed: Vec<(usize, &str)> = structure
            .elements
            .iter()
            .map(|element| (element.depth, element.element_type.as_str()))
            .collect();
        assert_eq!(listed, vec![(0, "Sect"), (1, "P")]);
        assert!(structure.tagged && !structure.truncated);
        assert_eq!(structure.elements[1].marked_content_ids, vec![0]);
    }

    /// PDFium reads a structure tree only for a tagged document: the same
    /// tree without `/MarkInfo /Marked true` lists nothing, and says the
    /// document is untagged rather than that the page has no elements.
    #[test]
    fn a_structure_tree_without_mark_info_is_untagged_and_unread() {
        let bytes = with_structure("", "[6 0 R]");
        let Some(document) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let structure = document.structure(1, 100).unwrap();
        assert!(!structure.tagged);
        assert!(structure.elements.is_empty() && !structure.truncated);
        assert_eq!(
            document.structure(1, 0).unwrap(),
            crate::PdfStructure {
                tagged: false,
                elements: Vec::new(),
                truncated: false,
            },
            "nothing is left out of an empty listing"
        );
    }

    /// A one-page document whose catalog's `/Outlines` is object 4 and
    /// whose entries are `entries`, objects 5 onwards.
    fn with_outline(entries: &[&str]) -> Vec<u8> {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>".to_string(),
            "<< /Type /Outlines /First 5 0 R /Count 3 >>".to_string(),
        ];
        objects.extend(entries.iter().map(|entry| entry.to_string()));
        assemble_pdf(&objects)
    }

    fn item(title: &str, depth: usize) -> PdfOutlineItem {
        PdfOutlineItem {
            title: title.to_string(),
            depth,
            page_number: Some(1),
        }
    }

    /// A hostile outline whose `/Next` loops back to its first entry and
    /// whose child's `/First` names its own parent lists each entry once
    /// and ends: the walk never revisits an entry, and nothing is left out,
    /// so it is not truncated.
    #[test]
    fn a_cyclic_outline_lists_each_entry_once_and_ends() {
        let bytes = with_outline(&[
            "<< /Title (A) /Parent 4 0 R /Next 6 0 R /First 7 0 R /Dest [3 0 R /Fit] >>",
            "<< /Title (B) /Parent 4 0 R /Next 5 0 R /Dest [3 0 R /Fit] >>",
            "<< /Title (A1) /Parent 5 0 R /First 5 0 R /Next 7 0 R /Dest [3 0 R /Fit] >>",
        ]);
        let Some(document) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        assert_eq!(
            document.outline(100),
            PdfOutline {
                items: vec![item("A", 0), item("A1", 1), item("B", 0)],
                truncated: false,
            }
        );
    }

    /// The cap is exact: `max_items` entries and `truncated` when more
    /// exist; no cap is reached when the outline fits; no outline is empty.
    #[test]
    fn the_outline_stops_at_max_items_and_says_so() {
        let bytes = with_outline(&[
            "<< /Title (A) /Parent 4 0 R /Next 6 0 R /Dest [3 0 R /Fit] >>",
            "<< /Title (B) /Parent 4 0 R /Next 7 0 R /Dest [3 0 R /Fit] >>",
            "<< /Title (C) /Parent 4 0 R /Dest [3 0 R /Fit] >>",
        ]);
        let Some(document) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let capped = document.outline(2);
        assert_eq!(capped.items, vec![item("A", 0), item("B", 0)]);
        assert!(capped.truncated);
        let exact = document.outline(3);
        assert_eq!(exact.items.len(), 3);
        assert!(!exact.truncated, "three entries fit a cap of three");
        assert_eq!(
            document.outline(0),
            PdfOutline {
                items: Vec::new(),
                truncated: true
            }
        );

        let plain = crate::test_support::text_pdf("No outline", "Body");
        let plain = PdfDocument::open(plain).unwrap();
        assert_eq!(
            plain.outline(10),
            PdfOutline {
                items: Vec::new(),
                truncated: false
            }
        );
        assert_eq!(plain.metadata(), crate::PdfMetadataInfo::default());
    }
}
