//! A clean-room GlassPDF consumer. Through the public APIs of glasspdf-core
//! and glasspdf-agent only, it opens, inspects, renders, edits, verifies and
//! exports the SDK's own fixtures, then prints one JSON summary.
//!
//! Exit codes: 0 when every check passed; 1 when one failed; 2, with
//! `UNVERIFIED`, when PDFium is not bound (set `GLASSPDF_PDFIUM_LIB_DIR`).
//! Nothing was checked then, so CI treats 2 as a failure too.
//!
//! Each new public capability extends this file (pdf-12 added host hooks,
//! limits and the per-page census, pdf-15 `verify_transaction` and the
//! preservation report, pdf-21 updating and removing an annotation by id,
//! pdf-20 reusing a source image as a stamp through the host's assets,
//! pdf-24a the agent crate's five tools driven through its server by a
//! host of this consumer's own, pdf-24c the same tools as an MCP session).

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use glasspdf_agent::{
    McpSession, PdfOutputRef, PdfToolAction, PdfToolError, PdfToolErrorCode, PdfToolHost,
    PdfToolIntent, PdfToolLimits, PdfToolServer, PdfToolTrace,
};
use glasspdf_core::{
    verify_transaction, verify_transaction_with_hooks, AnnotationKind, AnnotationOp, AnnotationRef,
    AnnotationUpdate, FieldValue, OverlayAlign, OverlayOp, OverlayText, PdfAnchor, PdfDocument,
    PdfError, PdfErrorKind, PdfHooks, PdfLimits, PdfLinkTarget, PdfOperation, PdfOperationOutcome,
    PdfProgress, PdfTransaction, PdfVerificationStatus, StampImageOp, StickyNoteOp, WatermarkLayer,
    WatermarkOp,
};
use serde_json::{json, Value};

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/glasspdf-core/fixtures/pdf/generated"
);
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

enum Failure {
    /// PDFium could not be bound: nothing was checked.
    Unbound(PdfError),
    Failed(String),
}

impl From<PdfToolError> for Failure {
    fn from(error: PdfToolError) -> Self {
        if error.code == PdfToolErrorCode::BackendUnavailable {
            Self::Unbound(PdfError::new(
                PdfErrorKind::BackendUnavailable,
                error.message,
            ))
        } else {
            Self::Failed(format!("{:?}: {}", error.code, error.message))
        }
    }
}

impl From<PdfError> for Failure {
    fn from(error: PdfError) -> Self {
        if error.is_backend_unavailable() {
            Self::Unbound(error)
        } else {
            Self::Failed(format!("{:?}: {}", error.kind, error.message))
        }
    }
}

fn ensure(passed: bool, check: &str) -> Result<(), Failure> {
    if passed {
        Ok(())
    } else {
        Err(Failure::Failed(format!("check failed: {check}")))
    }
}

fn fixture(name: &str) -> Result<Vec<u8>, Failure> {
    std::fs::read(format!("{FIXTURES}/{name}"))
        .map_err(|error| Failure::Failed(format!("could not read fixture {name}: {error}")))
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_SIGNATURE)
}

/// Reads, render, search, anchors, split and merge on a two-page document
/// with links, a rotated page and a sticky note.
fn read_linked_annotated() -> Result<Value, Failure> {
    let source = fixture("linked-annotated.pdf")?;
    let document = PdfDocument::open(source.clone())?;

    let pages = document.pages()?;
    ensure(pages.len() == 2, "linked-annotated has two pages")?;
    ensure(
        pages[1].intrinsic_rotation_degrees == 90.0,
        "page 2 keeps its /Rotate 90",
    )?;

    let capabilities = document.capabilities()?;
    ensure(
        capabilities.renders_pages
            && capabilities.text_selection
            && capabilities.search
            && capabilities.links
            && capabilities.edits,
        "an unsigned, unencrypted text PDF renders, selects, searches, links and edits",
    )?;

    let png = document.render_page(1, 300)?;
    ensure(is_png(&png), "render_page returns PNG bytes")?;

    let content = document.page_content(1)?;
    ensure(
        content.links.iter().any(|link| {
            link.target
                == PdfLinkTarget::ExternalUrl {
                    uri: "https://example.com/glasspdf".to_string(),
                }
        }),
        "page 1 carries its URI link",
    )?;
    ensure(
        content
            .links
            .iter()
            .any(|link| link.target == PdfLinkTarget::InternalPage { page_number: 2 }),
        "page 1 carries its link to page 2",
    )?;
    ensure(
        content.annotations.iter().any(|annotation| {
            annotation.id.as_deref() == Some("fixture-note")
                && annotation.kind == AnnotationKind::StickyNote
                && annotation.contents.as_deref() == Some("Retained review note")
        }),
        "page 1 carries its sticky note with id and contents",
    )?;

    let hits = document.search("needle", 10)?;
    ensure(
        hits.len() == 1 && hits[0].page_number == 2 && !hits[0].bboxes.is_empty(),
        "search finds the one needle, on page 2, with a box",
    )?;

    let resolved = document.resolve_anchor(&PdfAnchor::Pdf {
        page_number: 2,
        bbox: None,
        text: Some("Second page needle".to_string()),
    })?;
    ensure(
        resolved.page_number == 2 && !resolved.bboxes.is_empty(),
        "a text anchor resolves to boxes on its page",
    )?;

    let (parts, split_report) = document.split()?;
    ensure(
        parts.len() == 2
            && split_report.parts == 2
            && parts.iter().all(|part| part.page_count() == 1),
        "split yields one single-page document per page and reports the count",
    )?;
    let (merged, assembly) = PdfDocument::merge(&parts.iter().collect::<Vec<_>>())?;
    ensure(merged.page_count() == 2, "merge restores two pages")?;
    ensure(
        assembly.page_count == 2 && assembly.census.outline_items_after == 0,
        "merge reports what the copy kept",
    )?;
    ensure(
        merged.text_census()?.chars == document.text_census()?.chars,
        "split then merge keeps every extractable character",
    )?;
    ensure(
        merged
            .search("needle", 10)?
            .first()
            .map(|hit| hit.page_number)
            == Some(2),
        "merge keeps the page order",
    )?;

    let (reordered, receipt) = document.apply(&PdfTransaction {
        base_revision: Some(document.revision()?.clone()),
        actor: None,
        edits: vec![PdfOperation::ReorderPages { order: vec![2, 1] }],
    })?;
    ensure(
        receipt.verification.passed
            && reordered.text_layer(1)?.text.contains("Second page needle")
            && reordered
                .page_content(2)?
                .links
                .iter()
                .any(|link| link.target == PdfLinkTarget::InternalPage { page_number: 1 }),
        "a reorder moves the pages and their internal link follows its target",
    )?;

    ensure(
        document.bytes()?.as_ref() == source.as_slice(),
        "reads leave the source bytes untouched",
    )?;

    Ok(json!({
        "revision": document.revision()?,
        "pages": pages.len(),
        "capabilities": capabilities,
        "render_png_bytes": png.len(),
        "links": content.links.len(),
        "annotations": content.annotations.len(),
        "search_hits": hits.len(),
        "anchor_boxes": resolved.bboxes.len(),
        "split_parts": parts.len(),
        "merged_pages": merged.page_count(),
    }))
}

/// One guarded transaction (a sticky note, overlay text and a form fill),
/// its receipt, the exported bytes reopened and re-verified from the base
/// bytes alone, and the stale-base refusal.
fn edit_filled_form() -> Result<Value, Failure> {
    let base = fixture("filled-form.pdf")?;
    let document = PdfDocument::open(base.clone())?;
    let name_before = document
        .form_fields()?
        .into_iter()
        .find(|field| field.name == "Name")
        .and_then(|field| field.value);
    ensure(
        name_before.as_deref() == Some("Fixture Person"),
        "the Name field starts prefilled",
    )?;
    let census_before = document.text_census()?;

    let note = "Checked by the clean-room consumer";
    let transaction = PdfTransaction {
        base_revision: Some(document.revision()?.clone()),
        actor: Some("glasspdf clean-room consumer".to_string()),
        edits: vec![
            PdfOperation::Annotate {
                annotations: vec![AnnotationOp::StickyNote(StickyNoteOp {
                    page: 1,
                    at: [250.0, 350.0],
                    contents: note.to_string(),
                    author: "Clean-room consumer".to_string(),
                    color: [255, 220, 60],
                })],
            },
            PdfOperation::Overlay {
                operations: vec![OverlayOp::Text(OverlayText {
                    page: 1,
                    x: 30.0,
                    y: 200.0,
                    text: "Reviewed".to_string(),
                    size: 12.0,
                    align: OverlayAlign::Left,
                })],
            },
            PdfOperation::FillForm {
                fields: BTreeMap::from([(
                    "Name".to_string(),
                    FieldValue::Text("Clean Room".to_string()),
                )]),
            },
        ],
    };
    let (output, receipt) = document.apply(&transaction)?;
    ensure(
        receipt.base_revision_guarded,
        "the receipt checked the base",
    )?;
    ensure(
        receipt.steps.len() == 3,
        "the receipt reports all three steps",
    )?;
    ensure(
        receipt.verification.passed,
        "the receipt's verification passed",
    )?;

    let census = output.text_census()?;
    ensure(
        census.pages == 1 && census.chars > census_before.chars,
        "the overlay adds extractable text",
    )?;

    let exported = output.bytes()?.into_owned();
    let reopened = PdfDocument::open(exported.clone())?;
    ensure(
        reopened.revision()? == &receipt.output_revision,
        "the exported bytes are the receipt's output revision",
    )?;
    ensure(
        reopened
            .form_fields()?
            .iter()
            .any(|field| field.name == "Name" && field.value.as_deref() == Some("Clean Room")),
        "the reopened file carries the filled value",
    )?;
    ensure(
        reopened.annotations()?.iter().any(|annotation| {
            annotation.kind == AnnotationKind::StickyNote
                && annotation.contents.as_deref() == Some(note)
        }),
        "the reopened file carries the sticky note",
    )?;
    ensure(
        reopened
            .search("Reviewed", 5)?
            .iter()
            .any(|hit| hit.page_number == 1),
        "the reopened file's overlay text is searchable",
    )?;

    ensure(
        receipt.preservation.untouched_pages.is_empty()
            && receipt.preservation.form_values_changed.is_empty()
            && !receipt.preservation.byte_identical,
        "the one-page receipt keeps every other field and claims no byte identity",
    )?;
    let verified = verify_transaction(&base, &transaction, &exported)?;
    ensure(
        verified.status == PdfVerificationStatus::Passed && verified.differences.is_empty(),
        "verify_transaction passes the exported bytes against the base",
    )?;
    let mut tampered = transaction.clone();
    tampered.edits[1] = PdfOperation::Overlay {
        operations: vec![OverlayOp::Text(OverlayText {
            page: 1,
            x: 30.0,
            y: 200.0,
            text: "Rejected".to_string(),
            size: 12.0,
            align: OverlayAlign::Left,
        })],
    };
    let refuted = verify_transaction(&base, &tampered, &exported)?;
    ensure(
        refuted.status == PdfVerificationStatus::Failed && !refuted.differences.is_empty(),
        "verify_transaction fails the same bytes against a transaction they did not come from",
    )?;

    let stale = output.apply(&transaction).err().map(|error| error.kind);
    ensure(
        stale == Some(PdfErrorKind::StaleRevision),
        "a transaction composed against the source is refused on the output",
    )?;

    // The note, by the id its receipt named: reworded, then removed.
    let Some(PdfOperationOutcome::Annotate(annotated)) = receipt.steps.first() else {
        return Err(Failure::Failed(
            "the first step is not the annotate step".into(),
        ));
    };
    let note_ref = AnnotationRef::Id {
        id: annotated.annotations[0].id.clone(),
    };
    let edit_note = |document: &PdfDocument, edit: PdfOperation| {
        document.apply(&PdfTransaction {
            base_revision: Some(document.revision()?.clone()),
            actor: Some("glasspdf clean-room consumer".to_string()),
            edits: vec![edit],
        })
    };
    let (reworded, update_receipt) = edit_note(
        &output,
        PdfOperation::UpdateAnnotations {
            updates: vec![AnnotationUpdate {
                target: note_ref.clone(),
                contents: Some("Reworded by the clean-room consumer".to_string()),
                author: None,
            }],
        },
    )?;
    let (removed, remove_receipt) = edit_note(
        &reworded,
        PdfOperation::RemoveAnnotations {
            targets: vec![note_ref],
        },
    )?;
    ensure(
        update_receipt.verification.passed && remove_receipt.verification.passed,
        "the update and the removal pass their checks",
    )?;
    let listed = |document: &PdfDocument, contents: &str| -> Result<bool, Failure> {
        Ok(PdfDocument::open(document.bytes()?.into_owned())?
            .annotations()?
            .iter()
            .any(|annotation| annotation.contents.as_deref() == Some(contents)))
    };
    ensure(
        listed(&reworded, "Reworded by the clean-room consumer")?
            && !listed(&removed, "Reworded by the clean-room consumer")?,
        "the reworded note reads back, and is gone after its removal",
    )?;

    Ok(json!({
        "base_revision": receipt.base_revision,
        "output_revision": receipt.output_revision,
        "steps": receipt.steps.len(),
        "verification": receipt.verification,
        "preservation": receipt.preservation,
        "reverified": verified.status,
        "reverified_checks": verified.coverage.checks_run,
        "tampered_differences": refuted.differences,
        "exported_bytes": exported.len(),
        "text_chars_before": census_before.chars,
        "text_chars_after": census.chars,
        "stale_base_refused": true,
        "note_update": update_receipt.steps,
        "note_removal": remove_receipt.verification,
    }))
}

/// Host hooks that count the pages a walk reports and stop it after
/// `stop_after` of them.
struct StopAfter {
    stop_after: usize,
    pages: AtomicUsize,
}

impl PdfHooks for StopAfter {
    fn is_cancelled(&self) -> bool {
        self.pages.load(Ordering::SeqCst) >= self.stop_after
    }

    fn progress(&self, progress: PdfProgress) {
        if let PdfProgress::Page { .. } = progress {
            self.pages.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// A 120-page document: every page's needle found, the last page rendered,
/// a per-page census, and a host Stop that ends a census after two pages.
fn read_long() -> Result<Value, Failure> {
    let document = PdfDocument::open(fixture("long.pdf")?)?;
    ensure(document.page_count() == 120, "long has 120 pages")?;
    let limits = PdfLimits::CURRENT;
    let hits = document.search("needle", limits.max_search_results)?;
    ensure(
        hits.len() == 120 && hits.last().map(|hit| hit.page_number) == Some(120),
        "search finds a needle on each of the 120 pages",
    )?;
    let png = document.render_page(120, 300)?;
    ensure(is_png(&png), "the last page renders to PNG")?;
    let census = document.text_census()?;
    ensure(
        census.per_page_chars.len() == 120
            && census.per_page_chars.iter().sum::<usize>() == census.chars
            && census.pages_without_text().is_empty(),
        "the census counts each of the 120 pages and they sum to the whole",
    )?;
    let hooks = Arc::new(StopAfter {
        stop_after: 2,
        pages: AtomicUsize::new(0),
    });
    let stopped = document.with_hooks(hooks.clone()).text_census();
    ensure(
        matches!(&stopped, Err(error) if error.kind == PdfErrorKind::Cancelled)
            && hooks.pages.load(Ordering::SeqCst) == 2,
        "a host Stop ends the census after the pages it allowed",
    )?;
    Ok(json!({
        "pages": 120,
        "search_hits": hits.len(),
        "last_page_png_bytes": png.len(),
        "census_chars": census.chars,
        "stopped_census_pages": hooks.pages.load(Ordering::SeqCst),
    }))
}

/// A host that resolves one image asset by its name, the way GlassWork
/// resolves a path under its file policy.
struct OneAsset {
    name: &'static str,
    bytes: Vec<u8>,
}

impl PdfHooks for OneAsset {
    fn resolve_asset(&self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, PdfError> {
        if reference != self.name || self.bytes.len() > max_bytes {
            return Err(PdfError::new(
                PdfErrorKind::Io,
                format!("this host resolves only {:?}", self.name),
            ));
        }
        Ok(self.bytes.clone())
    }
}

/// scan.pdf's image extracted as a PNG and reused: stamped on another
/// document beside a background watermark, through a host that resolves
/// the asset, verified from the base bytes alone, then extracted again
/// unchanged. A host that resolves nothing stamps nothing.
fn reuse_scan_image() -> Result<Value, Failure> {
    let scan = PdfDocument::open(fixture("scan.pdf")?)?;
    let images = scan.images(1)?;
    ensure(
        images.len() == 1 && (images[0].width_px, images[0].height_px) == (30, 40),
        "scan.pdf draws one 30 x 40 image",
    )?;
    let png = scan.extract_image(1, 0)?;
    ensure(is_png(&png), "extract_image returns PNG bytes")?;

    let base = fixture("filled-form.pdf")?;
    let hooks = Arc::new(OneAsset {
        name: "scan-image.png",
        bytes: png.clone(),
    });
    let document = PdfDocument::open_with_hooks(base.clone(), hooks.clone())?;
    let transaction = PdfTransaction {
        base_revision: Some(document.revision()?.clone()),
        actor: None,
        edits: vec![
            PdfOperation::Watermark(WatermarkOp {
                text: "COPY".to_string(),
                pages: None,
                size: 48.0,
                color: [128, 128, 128],
                opacity: 0.2,
                rotation_degrees: 45.0,
                layer: WatermarkLayer::Background,
            }),
            PdfOperation::StampImage(StampImageOp {
                page: 1,
                rect: [20.0, 20.0, 50.0, 60.0],
                asset: "scan-image.png".to_string(),
                preserve_aspect: true,
            }),
        ],
    };
    let (output, receipt) = document.apply(&transaction)?;
    ensure(
        receipt.verification.passed,
        "a background watermark and the reused image verify on the saved page",
    )?;
    let stamped = output.images(1)?;
    ensure(
        stamped.len() == 1 && (stamped[0].width_px, stamped[0].height_px) == (30, 40),
        "the stamped page draws the reused image at its stored size",
    )?;
    ensure(
        output.extract_image(1, 0)? == png,
        "the stamped image extracts to the same PNG",
    )?;
    let verified = verify_transaction_with_hooks(&base, &transaction, &output.bytes()?, hooks)?;
    ensure(
        verified.status == PdfVerificationStatus::Passed,
        "the stamped output re-verifies from the base bytes and the host's asset",
    )?;
    let refused = PdfDocument::open(base)?.apply(&transaction);
    ensure(
        matches!(&refused, Err(error) if error.kind == PdfErrorKind::Unsupported),
        "a host that resolves no assets stamps nothing",
    )?;
    Ok(json!({
        "extracted_png_bytes": png.len(),
        "steps": receipt.steps,
        "verified": verified.status,
    }))
}

/// The fixtures by name, publication into memory, and the traces kept: a
/// host of this consumer's own for the agent server.
#[derive(Default)]
struct FixtureHost {
    published: Vec<(PdfToolIntent, Vec<u8>)>,
    traces: Vec<PdfToolTrace>,
}

impl PdfToolHost for FixtureHost {
    fn authorize(&mut self, intent: &PdfToolIntent) -> Result<(), String> {
        match intent.action {
            PdfToolAction::Save if intent.destination.is_none() => {
                Err("this host publishes only to a named destination".into())
            }
            _ => Ok(()),
        }
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        std::fs::read(format!("{FIXTURES}/{reference}")).map_err(|error| error.to_string())
    }
    fn write_output(
        &mut self,
        intent: &PdfToolIntent,
        bytes: &[u8],
    ) -> Result<PdfOutputRef, String> {
        self.published.push((intent.clone(), bytes.to_vec()));
        let revision = PdfDocument::open(bytes.to_vec())
            .and_then(|document| document.revision().cloned())
            .map_err(|error| error.message)?;
        Ok(PdfOutputRef {
            reference: format!("memory://{}", intent.destination.as_deref().unwrap_or("")),
            revision,
        })
    }
    fn record_trace(&mut self, trace: &PdfToolTrace) -> Result<(), String> {
        self.traces.push(trace.clone());
        Ok(())
    }
}

/// The five canonical tools through the agent server: open the prefilled
/// form, read its fields, fill one, re-verify and publish; the published
/// bytes carry the value, and the host's policy refusal publishes nothing.
fn drive_agent_server() -> Result<Value, Failure> {
    let mut server = PdfToolServer::new(FixtureHost::default(), PdfToolLimits::default());
    let opened = server.call("open_pdf", json!({"source": "filled-form.pdf"}))?;
    let pdf_id = opened["pdf_id"].clone();
    let revision = opened["revision"].clone();
    let fields = server.call(
        "inspect_pdf",
        json!({"pdf_id": pdf_id, "revision": revision, "query": {"kind": "forms"}}),
    )?;
    ensure(
        fields["items"]
            .as_array()
            .is_some_and(|fields| fields.iter().any(|field| field["name"] == "Name")),
        "inspect_pdf lists the Name field",
    )?;
    let applied = server.call(
        "apply_pdf_edits",
        json!({"pdf_id": pdf_id, "transaction": {"base_revision": revision, "edits": [
            {"op": "fill_form", "fields": {"Name": "Agent Server"}}
        ]}}),
    )?;
    let edited = applied["revision"].clone();
    let verified = server.call(
        "verify_pdf_edits",
        json!({"pdf_id": pdf_id, "revision": edited}),
    )?;
    ensure(
        verified["status"] == "verified",
        "verify_pdf_edits re-derives the fill",
    )?;
    let refused = server
        .call("save_pdf", json!({"pdf_id": pdf_id, "revision": edited}))
        .err()
        .map(|error| error.code);
    ensure(
        refused == Some(PdfToolErrorCode::HostRefused) && server.host().published.is_empty(),
        "the host's policy refuses an unnamed destination and nothing is published",
    )?;
    let saved = server.call(
        "save_pdf",
        json!({"pdf_id": pdf_id, "revision": edited, "destination": "agent-filled.pdf"}),
    )?;
    let (_, published) = &server.host().published[0];
    let name = PdfDocument::open(published.clone())?
        .form_fields()?
        .into_iter()
        .find(|field| field.name == "Name")
        .and_then(|field| field.value);
    ensure(
        saved["completion"] == "verified" && name.as_deref() == Some("Agent Server"),
        "save_pdf publishes the verified fill",
    )?;
    ensure(
        server.host().traces.len() == 6,
        "every call, the refused save included, reached the host's audit",
    )?;
    Ok(json!({
        "output": saved["output"],
        "completion": saved["completion"],
        "traces": server.host().traces.len(),
    }))
}

/// One JSON-RPC request through the session, and its reply.
fn rpc(
    session: &mut McpSession<FixtureHost>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, Failure> {
    session
        .handle(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
        .ok_or_else(|| Failure::Failed(format!("{method} got no reply")))
}

/// The same tools as an MCP client meets them: the lifecycle, the catalog,
/// a render as one PNG image block (its text without the base64) and a
/// host refusal as `isError` with no `structuredContent`.
fn drive_mcp_session() -> Result<Value, Failure> {
    let server = PdfToolServer::new(FixtureHost::default(), PdfToolLimits::default());
    let mut session = McpSession::new(server);
    rpc(
        &mut session,
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": env!("CARGO_PKG_NAME"), "version": "1"}}),
    )?;
    ensure(
        session
            .handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .is_none(),
        "a notification gets no reply",
    )?;
    let listed = rpc(&mut session, 2, "tools/list", json!({}))?;
    let tools = listed["result"]["tools"].as_array().map_or(0, Vec::len);
    ensure(tools == 5, "tools/list offers the five tools")?;
    let call = |session: &mut McpSession<FixtureHost>, id, name: &str, arguments: Value| {
        rpc(
            session,
            id,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        )
        .map(|reply| reply["result"].clone())
    };
    let opened = call(
        &mut session,
        3,
        "open_pdf",
        json!({"source": "filled-form.pdf"}),
    )?;
    if opened["isError"] == true {
        return Err(Failure::Failed(format!("open_pdf through MCP: {opened}")));
    }
    let opened = &opened["structuredContent"];
    let (pdf_id, revision) = (opened["pdf_id"].clone(), opened["revision"].clone());
    let rendered = call(
        &mut session,
        4,
        "inspect_pdf",
        json!({"pdf_id": pdf_id, "revision": revision, "query": {"kind": "render", "page": 1, "width_px": 300}}),
    )?;
    let data = rendered["structuredContent"]["image"]["data_base64"]
        .as_str()
        .unwrap_or_default();
    let image = json!({"type": "image", "data": data, "mimeType": "image/png"});
    ensure(
        // The PNG signature in base64.
        data.starts_with("iVBORw0KGgo")
            && rendered["content"].as_array().is_some_and(|content| {
                content.len() == 2
                    && content[1] == image
                    && content[0]["text"]
                        .as_str()
                        .is_some_and(|text| !text.contains(data))
            }),
        "a render is one PNG image block, and its text leaves the base64 out",
    )?;
    let refused = call(
        &mut session,
        5,
        "save_pdf",
        json!({"pdf_id": pdf_id, "revision": revision}),
    )?;
    let refusal: Value = refused["content"][0]["text"]
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    ensure(
        refused["isError"] == true
            && refused.get("structuredContent").is_none()
            && refusal["error"]["code"] == "host_refused"
            && session.server().host().published.is_empty(),
        "a host refusal is isError with its code, no structuredContent and nothing published",
    )?;
    Ok(json!({
        "tools": tools,
        "render_base64_chars": data.len(),
        "refused": refusal["error"]["code"],
        "traces": session.server().host().traces.len(),
    }))
}

fn run() -> Result<Value, Failure> {
    Ok(json!({
        "linked_annotated": read_linked_annotated()?,
        "filled_form": edit_filled_form()?,
        "long": read_long()?,
        "reused_image": reuse_scan_image()?,
        "agent_server": drive_agent_server()?,
        "mcp_session": drive_mcp_session()?,
    }))
}

fn main() -> ExitCode {
    let consumer = env!("CARGO_PKG_NAME");
    match run() {
        Ok(checks) => {
            let summary = json!({"consumer": consumer, "result": "passed", "checks": checks});
            println!("{summary:#}");
            ExitCode::SUCCESS
        }
        Err(Failure::Failed(reason)) => {
            let summary = json!({"consumer": consumer, "result": "failed", "reason": reason});
            println!("{summary:#}");
            ExitCode::from(1)
        }
        Err(Failure::Unbound(error)) => {
            eprintln!("UNVERIFIED: PDFium is not bound, so nothing was checked: {error}");
            let summary =
                json!({"consumer": consumer, "result": "unverified", "reason": error.message});
            println!("{summary:#}");
            ExitCode::from(2)
        }
    }
}
