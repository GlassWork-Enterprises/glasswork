//! The five tools through `PdfToolServer` with an in-memory host, against
//! the real PDFium. A test that finds no PDFium prints `Skipping` (which
//! the SDK workflow fails on) and returns.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use base64::Engine as _;
use glasspdf_agent::*;
use glasspdf_core::testing::{
    representative_document, representative_edit, representative_png, REPRESENTATIVE_ASSET,
};
use glasspdf_core::{PdfHooks, PdfOperationKind, PdfPassword, PdfRevision};
use serde_json::{json, Value};

#[derive(Default)]
struct MemoryHost {
    sources: BTreeMap<String, Vec<u8>>,
    assets: BTreeMap<String, Vec<u8>>,
    passwords: BTreeMap<String, String>,
    refuse: Option<PdfToolAction>,
    ocr: Option<PdfOcrText>,
    intents: Vec<PdfToolIntent>,
    asset_reads: Vec<String>,
    outputs: Vec<(PdfToolIntent, Vec<u8>)>,
    traces: Vec<PdfToolTrace>,
    hooks: Option<Arc<dyn PdfHooks>>,
    fail_traces: bool,
    /// What `write_output` reports in place of its own reference and the
    /// published bytes' revision: a host that misreports a publication.
    output_reference: Option<String>,
    output_revision: Option<PdfRevision>,
}

impl PdfToolHost for MemoryHost {
    fn authorize(&mut self, intent: &PdfToolIntent) -> Result<(), String> {
        self.intents.push(intent.clone());
        match self.refuse {
            Some(action) if action == intent.action => Err(format!("policy refuses {action:?}")),
            _ => Ok(()),
        }
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        self.sources
            .get(reference)
            .cloned()
            .ok_or_else(|| format!("no source {reference}"))
    }
    fn password(&mut self, reference: &str) -> Option<PdfPassword> {
        let password = self.passwords.get(reference)?;
        Some(PdfPassword::new(password.clone()).unwrap())
    }
    fn resolve_asset(&mut self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        self.asset_reads.push(reference.to_string());
        let bytes = self.assets.get(reference).ok_or("no such asset")?;
        if bytes.len() > max_bytes {
            return Err("over max_bytes".into());
        }
        Ok(bytes.clone())
    }
    fn write_output(
        &mut self,
        intent: &PdfToolIntent,
        bytes: &[u8],
    ) -> Result<PdfOutputRef, String> {
        self.outputs.push((intent.clone(), bytes.to_vec()));
        Ok(PdfOutputRef {
            reference: self
                .output_reference
                .clone()
                .unwrap_or_else(|| format!("memory://out/{}", self.outputs.len())),
            revision: self
                .output_revision
                .clone()
                .unwrap_or_else(|| PdfRevision::of(bytes)),
        })
    }
    fn record_trace(&mut self, trace: &PdfToolTrace) -> Result<(), String> {
        if self.fail_traces {
            return Err("audit store offline".into());
        }
        self.traces.push(trace.clone());
        Ok(())
    }
    fn hooks(&self) -> Arc<dyn PdfHooks> {
        self.hooks
            .clone()
            .unwrap_or_else(|| Arc::new(glasspdf_core::SystemHooks))
    }
    fn advertises_ocr(&self) -> bool {
        self.ocr.is_some()
    }
    fn ocr(&mut self, _pdf: &[u8], _pages: &[u32]) -> Result<PdfOcrText, String> {
        self.ocr.clone().ok_or_else(|| "no OCR".into())
    }
}

const FORM: &str = "memory://representative.pdf";
const ENCRYPTED: &str = "memory://encrypted-user.pdf";

fn host() -> MemoryHost {
    let mut host = MemoryHost::default();
    host.sources
        .insert(FORM.to_string(), representative_document());
    host.sources.insert(
        ENCRYPTED.to_string(),
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../glasspdf-core/fixtures/pdf/generated/encrypted-user.pdf"),
        )
        .unwrap(),
    );
    host.assets
        .insert(REPRESENTATIVE_ASSET.to_string(), representative_png());
    host
}

fn server(host: MemoryHost) -> PdfToolServer<MemoryHost> {
    PdfToolServer::with_session_id(host, PdfToolLimits::default(), "tools-test".into())
}

/// `open_pdf` on `source`, or `None` (having printed Skipping) without PDFium.
fn open(server: &mut PdfToolServer<MemoryHost>, source: &str) -> Option<(String, Value)> {
    match server.call("open_pdf", json!({ "source": source })) {
        Ok(opened) => Some((opened["pdf_id"].as_str().unwrap().to_string(), opened)),
        Err(error) if error.code == PdfToolErrorCode::BackendUnavailable => {
            eprintln!("Skipping glasspdf-agent tool test: {error}");
            None
        }
        Err(error) => panic!("open {source} failed: {error:?}"),
    }
}

fn inspect(
    server: &mut PdfToolServer<MemoryHost>,
    pdf_id: &str,
    revision: &Value,
    query: Value,
) -> Result<Value, PdfToolError> {
    server.call(
        "inspect_pdf",
        json!({"pdf_id": pdf_id, "revision": revision, "query": query}),
    )
}

fn apply(
    server: &mut PdfToolServer<MemoryHost>,
    pdf_id: &str,
    revision: &Value,
    kind: PdfOperationKind,
) -> Result<Value, PdfToolError> {
    server.call(
        "apply_pdf_edits",
        json!({
            "pdf_id": pdf_id,
            "transaction": {"base_revision": revision, "edits": [representative_edit(kind)]},
        }),
    )
}

/// Open, inspect, fill, verify and save: the handle moves to the edit's
/// revision, the replay verifies it, and the host publishes exactly those
/// bytes, which read back the filled value.
#[test]
fn the_five_tools_fill_verify_and_publish_a_form() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    assert_eq!(opened["page_count"], 2);
    assert_eq!(
        opened["form_state"],
        json!({"field_count": 2, "fillable_count": 2})
    );
    assert_eq!(opened["capabilities"]["ocr"], false);
    assert_eq!(opened["security"]["encrypted"], false);
    let revision = opened["revision"].clone();

    let pages = inspect(&mut server, &pdf_id, &revision, json!({"kind": "describe"})).unwrap();
    assert_eq!(pages["total"], 2);
    assert_eq!(pages["items"][1]["page_number"], 2);
    let forms = inspect(&mut server, &pdf_id, &revision, json!({"kind": "forms"})).unwrap();
    let names: Vec<&str> = forms["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| field["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["name", "agree"]);

    let applied = apply(&mut server, &pdf_id, &revision, PdfOperationKind::FillForm).unwrap();
    assert_eq!(applied["completion_state"], "edited_not_saved");
    assert_eq!(applied["receipt"]["verification"]["status"], "passed");
    let edited = applied["revision"].clone();
    assert_ne!(edited, revision);

    let verified = server
        .call(
            "verify_pdf_edits",
            json!({"pdf_id": pdf_id, "revision": edited}),
        )
        .unwrap();
    assert_eq!(verified["status"], "verified", "{verified:#}");
    assert_eq!(verified["verification"]["status"], "passed");

    let saved = server
        .call(
            "save_pdf",
            json!({"pdf_id": pdf_id, "revision": edited, "destination": "memory://filled.pdf"}),
        )
        .unwrap();
    assert_eq!(saved["completion"], "verified");
    assert_eq!(saved["completion_state"], "saved");
    assert_eq!(saved["output"]["reference"], "memory://out/1");
    assert_eq!(saved["content_hash"], edited["content_hash"]);
    let (intent, bytes) = &server.host().outputs[0];
    assert_eq!(intent.destination.as_deref(), Some("memory://filled.pdf"));
    assert_eq!(
        serde_json::to_value(PdfRevision::of(bytes)).unwrap(),
        edited
    );
    let published = glasspdf_core::PdfDocument::open(bytes.clone()).unwrap();
    let name = published
        .form_fields()
        .unwrap()
        .into_iter()
        .find(|field| field.name == "name")
        .unwrap();
    assert_eq!(name.value.as_deref(), Some("Representative"));
    // Every call was traced, with the tool's name.
    let tools: Vec<&str> = server
        .host()
        .traces
        .iter()
        .map(|trace| trace.tool.as_str())
        .collect();
    assert_eq!(
        tools,
        [
            "open_pdf",
            "inspect_pdf",
            "inspect_pdf",
            "apply_pdf_edits",
            "verify_pdf_edits",
            "save_pdf"
        ]
    );
}

/// `apply_pdf_edits` with one `fill_form` edit of `fields` on the handle's
/// `revision`.
fn fill(
    server: &mut PdfToolServer<MemoryHost>,
    pdf_id: &str,
    revision: &Value,
    fields: Value,
) -> Result<Value, PdfToolError> {
    server.call(
        "apply_pdf_edits",
        json!({
            "pdf_id": pdf_id,
            "transaction": {"base_revision": revision, "edits": [{"op": "fill_form", "fields": fields}]},
        }),
    )
}

/// A box the agent ticked can be unticked on the next revision: the
/// render losing the tick agrees with the request.
#[test]
fn apply_pdf_edits_can_untick_a_box_it_ticked() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let ticked = fill(
        &mut server,
        &pdf_id,
        &opened["revision"],
        json!({"agree": true}),
    )
    .unwrap();
    assert_eq!(ticked["receipt"]["verification"]["passed"], true);
    let unticked = fill(
        &mut server,
        &pdf_id,
        &ticked["revision"],
        json!({"agree": false}),
    )
    .unwrap_or_else(|error| panic!("{error:?}"));
    assert_eq!(
        unticked["receipt"]["verification"]["passed"], true,
        "{unticked:#}"
    );
}

/// A fill whose widget never draws (`/F 2`, hidden) fails, and the error
/// says what `fields_not_visible` means, so a caller does not resend the
/// same values; kinds that did not fail get no line.
#[test]
fn a_failed_fill_says_why_each_field_failed() {
    const HIDDEN: &str = "memory://hidden-field.pdf";
    let mut host = host();
    host.sources.insert(
        HIDDEN.to_string(),
        glasspdf_core::testing::assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [6 0 R] \
             /Contents 4 0 R /Resources << /Font << /Helv 7 0 R >> >> >>"
                .to_string(),
            glasspdf_core::testing::stream("BT /Helv 12 Tf 72 700 Td (Name:) Tj ET"),
            "<< /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [150 690 400 715] \
             /F 2 /DA (/Helv 10 Tf 0 g) /P 3 0 R >>"
                .to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ]),
    );
    let mut server = server(host);
    let Some((pdf_id, opened)) = open(&mut server, HIDDEN) else {
        return;
    };
    let error = fill(
        &mut server,
        &pdf_id,
        &opened["revision"],
        json!({"name": "Ada"}),
    )
    .unwrap_err();
    assert_eq!(
        error.code,
        PdfToolErrorCode::VerificationFailed,
        "{error:?}"
    );
    assert!(
        error
            .message
            .contains("fields_not_visible: each field's value is stored"),
        "{error:?}"
    );
    assert!(!error.message.contains("fields_not_set:"), "{error:?}");
}

/// A read-only checkbox (`/Ff 1`) ignores PDFium's click, so the fill
/// leaves it in both fields_not_set and fields_not_visible. The
/// fields_not_visible line must not tell the caller its value is stored.
#[test]
fn a_field_that_did_not_take_is_not_said_to_be_stored() {
    const READ_ONLY: &str = "memory://read-only-checkbox.pdf";
    let mut host = host();
    host.sources.insert(
        READ_ONLY.to_string(),
        glasspdf_core::testing::assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >>".to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 1 /T (agree) /Rect [130 640 150 660] \
             /F 4 /V /Off /AS /Off /P 3 0 R /MK << /BC [0 0 0] >> \
             /AP << /N << /Yes 5 0 R /Off 6 0 R >> >> >>"
                .to_string(),
            "<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Length 17 >>\nstream\n\
             0 g 3 3 14 14 re f\nendstream"
                .to_string(),
            "<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Length 0 >>\nstream\n\nendstream"
                .to_string(),
        ]),
    );
    let mut server = server(host);
    let Some((pdf_id, opened)) = open(&mut server, READ_ONLY) else {
        return;
    };
    let error = fill(
        &mut server,
        &pdf_id,
        &opened["revision"],
        json!({"agree": true}),
    )
    .unwrap_err();
    assert_eq!(
        error.code,
        PdfToolErrorCode::VerificationFailed,
        "{error:?}"
    );
    for list in [
        "\"fields_not_set\":[\"agree\"]",
        "\"fields_not_visible\":[\"agree\"]",
    ] {
        assert!(error.message.contains(list), "{list} {error:?}");
    }
    assert!(
        error.message.contains(
            "fields_not_visible: each field's value is stored unless the field is also in \
             fields_not_set"
        ),
        "{error:?}"
    );
}

/// A revision the handle has moved past is stale, a malformed one is
/// invalid, and an unguarded transaction is refused; none of them changes
/// the handle.
#[test]
fn stale_malformed_and_unguarded_requests_are_refused() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let revision = opened["revision"].clone();
    let edited = apply(&mut server, &pdf_id, &revision, PdfOperationKind::Rotate).unwrap()
        ["revision"]
        .clone();
    let stale = inspect(&mut server, &pdf_id, &revision, json!({"kind": "describe"})).unwrap_err();
    assert_eq!(stale.code, PdfToolErrorCode::StaleRevision);
    assert!(stale
        .message
        .contains("latest successful apply_pdf_edits result"));
    server
        .call(
            "inspect_pdf",
            json!({"pdf_id":pdf_id, "revision":edited, "query":{"kind":"describe"}}),
        )
        .unwrap();

    let stale = apply(&mut server, &pdf_id, &revision, PdfOperationKind::Rotate).unwrap_err();
    assert_eq!(stale.code, PdfToolErrorCode::StaleRevision);
    let mut malformed = edited.clone();
    malformed["content_hash"] = json!("g".repeat(64));
    let invalid = inspect(
        &mut server,
        &pdf_id,
        &malformed,
        json!({"kind": "describe"}),
    )
    .unwrap_err();
    assert_eq!(invalid.code, PdfToolErrorCode::InvalidRequest);
    assert!(invalid.message.contains("64 hexadecimal"), "{invalid}");
    let unguarded = server
        .call(
            "apply_pdf_edits",
            json!({"pdf_id": pdf_id, "transaction": {"edits": [representative_edit(PdfOperationKind::Rotate)]}}),
        )
        .unwrap_err();
    assert_eq!(unguarded.code, PdfToolErrorCode::InvalidRequest);
    assert!(unguarded.message.contains("base_revision"), "{unguarded}");
    // The handle is still on the one edit.
    inspect(&mut server, &pdf_id, &edited, json!({"kind": "describe"})).unwrap();
    let unknown = server.call("pdf_edit", json!({})).unwrap_err();
    assert_eq!(unknown.code, PdfToolErrorCode::InvalidRequest);
}

/// A cursor pages through the text of every page, one page at a time, and
/// is refused for any other query, handle or revision: a cursor taken
/// before an edit never pages into the edited revision's results.
#[test]
fn a_cursor_is_bound_to_its_handle_revision_and_query() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let revision = opened["revision"].clone();
    let text = |cursor: Value| json!({"pdf_id": pdf_id, "revision": revision, "query": {"kind": "text"}, "limit": 1, "cursor": cursor});
    let first = server.call("inspect_pdf", text(Value::Null)).unwrap();
    assert_eq!(first["items"][0]["page"], 1);
    assert_eq!(first["complete"], false);
    let cursor = first["next_cursor"].clone();
    assert!(cursor.is_string());
    let second = server.call("inspect_pdf", text(cursor.clone())).unwrap();
    assert_eq!(second["items"][0]["page"], 2);
    assert!(second["items"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Page two is never touched"));
    assert_eq!(second["complete"], true);
    assert!(second["next_cursor"].is_null());

    let other_query = server
        .call(
            "inspect_pdf",
            json!({"pdf_id": pdf_id, "revision": revision, "query": {"kind": "describe"}, "cursor": cursor}),
        )
        .unwrap_err();
    assert_eq!(other_query.code, PdfToolErrorCode::InvalidRequest);
    assert!(other_query.message.contains("different"), "{other_query}");
    let Some((other_id, _)) = open(&mut server, FORM) else {
        return;
    };
    let other_handle = server
        .call(
            "inspect_pdf",
            json!({"pdf_id": other_id, "revision": revision, "query": {"kind": "text"}, "cursor": cursor}),
        )
        .unwrap_err();
    assert_eq!(other_handle.code, PdfToolErrorCode::InvalidRequest);
    assert!(other_handle.message.contains("different"), "{other_handle}");

    let edited = apply(&mut server, &pdf_id, &revision, PdfOperationKind::Rotate).unwrap()
        ["revision"]
        .clone();
    let other_revision = server
        .call(
            "inspect_pdf",
            json!({"pdf_id": pdf_id, "revision": edited, "query": {"kind": "text"}, "limit": 1, "cursor": cursor}),
        )
        .unwrap_err();
    assert_eq!(other_revision.code, PdfToolErrorCode::InvalidRequest);
    assert!(
        other_revision.message.contains("different"),
        "{other_revision}"
    );
}

/// A password comes only from the host: without one an encrypted file is
/// `password_required`, a password in tool input is refused and redacted
/// from the trace, and with the host's password the file opens, edits,
/// re-verifies and publishes bytes that still need it.
#[test]
fn passwords_come_from_the_host_and_never_reach_a_trace() {
    let secret = "hunter2-model-secret";
    let mut server = server(host());
    if open(&mut server, FORM).is_none() {
        return;
    }
    let required = server
        .call("open_pdf", json!({"source": ENCRYPTED}))
        .unwrap_err();
    assert_eq!(required.code, PdfToolErrorCode::PasswordRequired);
    let smuggled = server
        .call("open_pdf", json!({"source": ENCRYPTED, "password": secret}))
        .unwrap_err();
    assert_eq!(smuggled.code, PdfToolErrorCode::InvalidRequest);
    let traced = serde_json::to_string(&server.host().traces).unwrap();
    assert!(!traced.contains(secret), "the trace carries the password");
    assert!(!smuggled.message.contains(secret), "{smuggled}");
    assert_eq!(
        server.host().traces.last().unwrap().request["password"],
        "[redacted]"
    );

    server
        .host_mut()
        .passwords
        .insert(ENCRYPTED.to_string(), "glasspdf".to_string());
    let (pdf_id, opened) = open(&mut server, ENCRYPTED).unwrap();
    assert_eq!(opened["security"]["opened_with_host_password"], true);
    assert_eq!(opened["security"]["encrypted"], true);
    let revision = opened["revision"].clone();
    let applied = server
        .call(
            "apply_pdf_edits",
            json!({"pdf_id": pdf_id, "transaction": {"base_revision": revision, "edits": [
                {"op": "annotate", "annotations": [{"kind": "sticky_note", "page": 1, "at": [200.0, 100.0],
                  "contents": "Host-password note", "author": "Tools", "color": [255, 220, 60]}]}
            ]}}),
        )
        .unwrap();
    let edited = applied["revision"].clone();
    let saved = server
        .call("save_pdf", json!({"pdf_id": pdf_id, "revision": edited}))
        .unwrap();
    assert_eq!(saved["completion"], "verified", "{saved:#}");
    let (_, bytes) = server.host().outputs.last().unwrap();
    let reopened = glasspdf_core::PdfDocument::open(bytes.clone()).unwrap_err();
    assert_eq!(reopened.kind, glasspdf_core::PdfErrorKind::PasswordRequired);
    let traced = serde_json::to_string(&server.host().traces).unwrap();
    assert!(
        !traced.contains("glasspdf\""),
        "the host's password reached a trace"
    );
}

/// OCR is the host's: refused without it, and labelled with its engine
/// when it answers exactly the pages asked.
#[test]
fn ocr_is_refused_unless_the_host_advertises_it() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let revision = opened["revision"].clone();
    let refused = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "ocr", "pages": [1]}),
    )
    .unwrap_err();
    assert_eq!(refused.code, PdfToolErrorCode::Unsupported);

    let mut with_ocr = host();
    with_ocr.ocr = Some(PdfOcrText {
        engine: "test-engine 1.0".into(),
        pages: vec![PdfOcrPage {
            page: 2,
            text: "Recognized".into(),
        }],
    });
    let mut server = self::server(with_ocr);
    let (pdf_id, opened) = open(&mut server, FORM).unwrap();
    assert_eq!(opened["capabilities"]["ocr"], true);
    let revision = opened["revision"].clone();
    let read = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "ocr", "pages": [2, 2]}),
    )
    .unwrap();
    assert_eq!(read["items"], json!([{"page": 2, "text": "Recognized"}]));
    assert!(read["warnings"][0]
        .as_str()
        .unwrap()
        .contains("test-engine 1.0"));
    let wrong = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "ocr", "pages": [1]}),
    )
    .unwrap_err();
    assert_eq!(wrong.code, PdfToolErrorCode::Io);
    let outside = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "ocr", "pages": [3]}),
    )
    .unwrap_err();
    assert_eq!(outside.code, PdfToolErrorCode::InvalidRequest);
}

/// A render is a base64 PNG of the width asked, clamped to the tool's
/// width, and refused when the PNG is over the render budget.
#[test]
fn a_render_is_a_png_within_the_render_budget() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let revision = opened["revision"].clone();
    let rendered = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "render", "page": 1, "width_px": 400}),
    )
    .unwrap();
    assert_eq!(rendered["image"]["media_type"], "image/png");
    assert_eq!(rendered["image"]["width_px"], 400);
    let png = base64::engine::general_purpose::STANDARD
        .decode(rendered["image"]["data_base64"].as_str().unwrap())
        .unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let wide = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "render", "page": 1, "width_px": 5000}),
    )
    .unwrap();
    assert_eq!(wide["image"]["width_px"], 1600);
    assert!(wide["warnings"][0].as_str().unwrap().contains("clamped"));

    let mut tight = PdfToolServer::with_session_id(
        host(),
        PdfToolLimits {
            max_render_bytes: png.len() - 1,
            ..PdfToolLimits::default()
        },
        "tight".into(),
    );
    let (pdf_id, _) = open(&mut tight, FORM).unwrap();
    let over = inspect(
        &mut tight,
        &pdf_id,
        &revision,
        json!({"kind": "render", "page": 1, "width_px": 400}),
    )
    .unwrap_err();
    assert_eq!(over.code, PdfToolErrorCode::LimitExceeded);
}

/// The host's refusal is `host_refused` and stops the call before the
/// host resolves or publishes anything.
#[test]
fn a_host_refusal_resolves_and_publishes_nothing() {
    let mut refusing = host();
    refusing.refuse = Some(PdfToolAction::Save);
    let mut server = server(refusing);
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let refused = server
        .call(
            "save_pdf",
            json!({"pdf_id": pdf_id, "revision": opened["revision"]}),
        )
        .unwrap_err();
    assert_eq!(refused.code, PdfToolErrorCode::HostRefused);
    assert!(server.host().outputs.is_empty());

    let mut refusing = host();
    refusing.refuse = Some(PdfToolAction::Apply);
    let mut server = self::server(refusing);
    let (pdf_id, opened) = open(&mut server, FORM).unwrap();
    let refused = apply(
        &mut server,
        &pdf_id,
        &opened["revision"],
        PdfOperationKind::StampImage,
    )
    .unwrap_err();
    assert_eq!(refused.code, PdfToolErrorCode::HostRefused);
    assert!(
        server.host().asset_reads.is_empty(),
        "an asset was read before authorization"
    );
}

/// A stamp's asset is authorized by name, resolved once through the host,
/// and replayed from the same bytes, so the edit re-verifies.
#[test]
fn a_stamp_asset_is_authorized_resolved_and_replayed() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let applied = apply(
        &mut server,
        &pdf_id,
        &opened["revision"],
        PdfOperationKind::StampImage,
    )
    .unwrap();
    let intent = server.host().intents.last().unwrap();
    assert_eq!(intent.action, PdfToolAction::Apply);
    assert_eq!(intent.asset_sources, [REPRESENTATIVE_ASSET]);
    assert_eq!(server.host().asset_reads, [REPRESENTATIVE_ASSET]);
    let verified = server
        .call(
            "verify_pdf_edits",
            json!({"pdf_id": pdf_id, "revision": applied["revision"]}),
        )
        .unwrap();
    assert_eq!(verified["status"], "verified", "{verified:#}");
    assert_eq!(
        server.host().asset_reads.len(),
        1,
        "verify re-read the asset"
    );
}

/// An edit whose own checks fail is not committed: a white image on a
/// white page does not show, so the handle stays where it was.
#[test]
fn an_edit_whose_checks_fail_is_not_committed() {
    let mut blank = host();
    let white = image::RgbImage::from_pixel(8, 8, image::Rgb([255, 255, 255]));
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(white)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    blank.assets.insert(REPRESENTATIVE_ASSET.to_string(), png);
    let mut server = server(blank);
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let revision = opened["revision"].clone();
    let failed = apply(
        &mut server,
        &pdf_id,
        &revision,
        PdfOperationKind::StampImage,
    )
    .unwrap_err();
    assert_eq!(
        failed.code,
        PdfToolErrorCode::VerificationFailed,
        "{failed}"
    );
    assert!(failed.message.contains("stamps_not_visible"), "{failed}");
    inspect(&mut server, &pdf_id, &revision, json!({"kind": "describe"})).unwrap();
    let saved = server
        .call("save_pdf", json!({"pdf_id": pdf_id, "revision": revision}))
        .unwrap();
    assert_eq!(saved["completion"], "unedited");
}

/// The server's own budgets refuse before anything changes: request bytes
/// (with the refusal traced), open handles and the edits in one
/// transaction.
#[test]
fn the_tool_limits_refuse_before_anything_changes() {
    let limits = PdfToolLimits {
        max_documents: 1,
        max_request_bytes: 2048,
        max_operations: 1,
        ..PdfToolLimits::default()
    };
    let mut server = PdfToolServer::with_session_id(host(), limits, "limits".into());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let second = server
        .call("open_pdf", json!({"source": FORM}))
        .unwrap_err();
    assert_eq!(second.code, PdfToolErrorCode::LimitExceeded);
    let revision = opened["revision"].clone();
    // Over the 2048-byte request budget, though no reference in it is over
    // its own limit and the core would search the phrase.
    let long_search = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "search", "query": "never touched ".repeat(220)}),
    )
    .unwrap_err();
    assert_eq!(long_search.code, PdfToolErrorCode::LimitExceeded);
    assert!(
        long_search
            .message
            .contains("request exceeds this host's 2048 byte budget"),
        "{long_search}"
    );
    let traced = server.host().traces.last().unwrap();
    assert_eq!(traced.tool, "inspect_pdf");
    assert_eq!(traced.result["error"]["code"], "limit_exceeded");
    let two = server
        .call(
            "apply_pdf_edits",
            json!({"pdf_id": pdf_id, "transaction": {"base_revision": revision, "edits": [
                representative_edit(PdfOperationKind::Rotate), representative_edit(PdfOperationKind::Rotate)
            ]}}),
        )
        .unwrap_err();
    assert_eq!(two.code, PdfToolErrorCode::LimitExceeded);
    inspect(&mut server, &pdf_id, &revision, json!({"kind": "describe"})).unwrap();
    assert!(server.close(&pdf_id));
    open(&mut server, FORM).unwrap();

    // A reference over its own limit, inside the default request budget.
    let mut server = self::server(host());
    let oversized = server
        .call(
            "open_pdf",
            json!({"source": "x".repeat(MAX_REFERENCE_BYTES)}),
        )
        .unwrap_err();
    assert_eq!(oversized.code, PdfToolErrorCode::LimitExceeded);
    assert!(
        oversized.message.contains("references must fit"),
        "{oversized}"
    );
}

/// A source over the retained-byte budget is refused before PDFium parses
/// it: these bytes are no PDF, and the refusal is the budget's, not
/// `malformed`.
#[test]
fn a_source_over_the_retained_budget_is_refused_before_it_is_parsed() {
    let mut over = host();
    over.sources
        .insert("memory://big.bin".to_string(), vec![b'x'; 4096]);
    let mut server = PdfToolServer::with_session_id(
        over,
        PdfToolLimits {
            max_retained_bytes: 4095,
            ..PdfToolLimits::default()
        },
        "retained".into(),
    );
    let refused = server
        .call("open_pdf", json!({"source": "memory://big.bin"}))
        .unwrap_err();
    assert_eq!(refused.code, PdfToolErrorCode::LimitExceeded, "{refused}");
    assert!(refused.message.contains("4096-byte source"), "{refused}");
}

/// Every query kind refuses a field it does not take, fieldless kinds
/// included: `{"kind": "forms", "page": 2}` is refused, never read as every
/// page's fields. The kinds come from the schema a model is shown, whose
/// every kind says `additionalProperties: false`.
#[test]
fn every_query_kind_refuses_a_field_it_does_not_take() {
    let catalog = tool_catalog();
    let kinds = catalog[1]["inputSchema"]["definitions"]["PdfQuery"]["oneOf"]
        .as_array()
        .unwrap();
    assert_eq!(kinds.len(), 16);
    let mut server = server(host());
    for kind in kinds {
        assert_eq!(kind["additionalProperties"], false, "{kind}");
        let name = kind["properties"]["kind"]["enum"][0].as_str().unwrap();
        let refused = server
            .call(
                "inspect_pdf",
                json!({"pdf_id": "pdf-unopened", "revision": PdfRevision::of(b""),
                       "query": {"kind": name, "pages_filter": [2]}}),
            )
            .unwrap_err();
        assert_eq!(refused.code, PdfToolErrorCode::InvalidRequest, "{name}");
        assert!(
            refused.message.contains("unknown field"),
            "{name}: {refused}"
        );
    }
    let forms = server
        .call(
            "inspect_pdf",
            json!({"pdf_id": "pdf-unopened", "revision": PdfRevision::of(b""),
                   "query": {"kind": "forms", "page": 2}}),
        )
        .unwrap_err();
    assert_eq!(forms.code, PdfToolErrorCode::InvalidRequest);
    assert!(forms.message.contains("unknown field `page`"), "{forms}");
}

/// A host that publishes and then reports another revision, or a reference
/// too long for a result, gets an error that names the publication, not
/// one that implies nothing was published.
#[test]
fn a_save_that_fails_after_publishing_names_the_publication() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let save = json!({"pdf_id": pdf_id, "revision": opened["revision"]});
    server.host_mut().output_reference = Some("memory://out/misreported".into());
    server.host_mut().output_revision = Some(PdfRevision::of(b"other bytes"));
    let misreported = server.call("save_pdf", save.clone()).unwrap_err();
    assert_eq!(misreported.code, PdfToolErrorCode::VerificationFailed);
    assert!(
        misreported
            .message
            .contains("published this revision as \"memory://out/misreported\""),
        "{misreported}"
    );
    assert!(misreported.message.contains("different content revision"));

    server.host_mut().output_revision = None;
    let long = format!("memory://out/{}", "x".repeat(MAX_REFERENCE_BYTES));
    server.host_mut().output_reference = Some(long.clone());
    let too_long = server.call("save_pdf", save).unwrap_err();
    assert_eq!(too_long.code, PdfToolErrorCode::LimitExceeded);
    assert!(
        too_long
            .message
            .contains(&format!("published this revision as {:?}", &long[..256])),
        "{too_long}"
    );
    assert!(too_long.message.contains("cut at 256 bytes"), "{too_long}");
    assert_eq!(server.host().outputs.len(), 2, "both saves published");
}

/// Every query kind but render and ocr answers on the representative
/// document with the envelope every result carries.
#[test]
fn every_read_query_answers_in_the_common_envelope() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let revision = opened["revision"].clone();
    for query in [
        json!({"kind": "describe"}),
        json!({"kind": "text", "page": 1}),
        json!({"kind": "search", "query": "never touched"}),
        json!({"kind": "content", "page": 2}),
        json!({"kind": "links", "page": 2}),
        json!({"kind": "forms"}),
        json!({"kind": "annotations", "page": 2}),
        json!({"kind": "structure", "page": 1}),
        json!({"kind": "outline"}),
        json!({"kind": "metadata"}),
        json!({"kind": "security"}),
        json!({"kind": "fonts"}),
        json!({"kind": "tables"}),
        json!({"kind": "images", "page": 2}),
    ] {
        let result = inspect(&mut server, &pdf_id, &revision, query.clone())
            .unwrap_or_else(|error| panic!("{query}: {error:?}"));
        for key in [
            "pdf_id",
            "revision",
            "items",
            "complete",
            "truncated",
            "next_cursor",
            "warnings",
        ] {
            assert!(result.get(key).is_some(), "{query}: no {key} in {result}");
        }
    }
    let hits = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "search", "query": "never touched"}),
    )
    .unwrap();
    assert_eq!(hits["items"][0]["page_number"], 2);
    let links = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "links", "page": 2}),
    )
    .unwrap();
    assert_eq!(
        links["items"][0]["target"]["uri"],
        "https://example.com/untouched"
    );
    let notes = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "annotations", "page": 2}),
    )
    .unwrap();
    assert!(notes["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|note| note["id"] == "existing-note"));
    let images = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "images", "page": 2}),
    )
    .unwrap();
    assert_eq!(images["total"], 1);
    let untagged = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "structure", "page": 1}),
    )
    .unwrap();
    assert!(untagged["warnings"][0]
        .as_str()
        .unwrap()
        .contains("not tagged"));
    let outside = inspect(
        &mut server,
        &pdf_id,
        &revision,
        json!({"kind": "content", "page": 3}),
    )
    .unwrap_err();
    assert_eq!(outside.code, PdfToolErrorCode::InvalidRequest);
}

/// The catalog names exactly the five tools, and apply's schema is the
/// core's operation enum, every op included.
#[test]
fn the_catalog_offers_the_five_tools_and_every_op() {
    let catalog = tool_catalog();
    let names: Vec<&str> = catalog
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, TOOL_NAMES);
    let apply = serde_json::to_string(&catalog[2]["inputSchema"]).unwrap();
    for kind in glasspdf_core::testing::kinds() {
        let op = serde_json::to_value(kind).unwrap();
        assert!(
            apply.contains(&format!("\"{}\"", op.as_str().unwrap())),
            "{kind:?}"
        );
    }
    // The core leaves base_revision optional; this tool requires it.
    let transaction = &catalog[2]["inputSchema"]["definitions"]["PdfTransaction"];
    assert_eq!(transaction["required"], json!(["base_revision", "edits"]));
    assert_eq!(
        transaction["properties"]["base_revision"]["$ref"],
        "#/definitions/PdfRevision"
    );
    assert!(transaction["properties"]["base_revision"]
        .get("anyOf")
        .is_none());
    let open = serde_json::to_string(&catalog[0]["inputSchema"]).unwrap();
    assert!(
        !open.to_lowercase().contains("password\""),
        "open_pdf offers a password field"
    );
}

/// The host's hooks reach every document a handle derives: its ids stamp a
/// created annotation, and its Stop ends a later read as `cancelled`.
#[test]
fn the_hosts_hooks_stamp_ids_and_stop_reads() {
    struct HostHooks(AtomicBool);
    impl PdfHooks for HostHooks {
        fn is_cancelled(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        fn new_annotation_id(&self) -> String {
            "host-minted".to_string()
        }
    }
    let hooks = Arc::new(HostHooks(AtomicBool::new(false)));
    let mut hooked = host();
    hooked.hooks = Some(hooks.clone());
    let mut server = server(hooked);
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    let applied = apply(
        &mut server,
        &pdf_id,
        &opened["revision"],
        PdfOperationKind::Annotate,
    )
    .unwrap();
    assert_eq!(
        applied["receipt"]["steps"][0]["annotations"][0]["id"],
        "glasswork-host-minted"
    );
    hooks.0.store(true, Ordering::SeqCst);
    let stopped = inspect(
        &mut server,
        &pdf_id,
        &applied["revision"],
        json!({"kind": "search", "query": "Name"}),
    )
    .unwrap_err();
    assert_eq!(stopped.code, PdfToolErrorCode::Cancelled, "{stopped}");
}

/// A save whose audit record fails keeps its published reference and says
/// the audit failed; a refusal whose audit fails says both.
#[test]
fn an_audit_failure_is_reported_and_never_hides_a_publication() {
    let mut server = server(host());
    let Some((pdf_id, opened)) = open(&mut server, FORM) else {
        return;
    };
    server.host_mut().fail_traces = true;
    let saved = server
        .call(
            "save_pdf",
            json!({"pdf_id": pdf_id, "revision": opened["revision"]}),
        )
        .unwrap();
    assert_eq!(saved["completion_state"], "audit_failed");
    assert_eq!(saved["audit_error"], "audit store offline");
    assert_eq!(saved["output"]["reference"], "memory://out/1");
    let refused = server
        .call("open_pdf", json!({"source": "memory://missing.pdf"}))
        .unwrap_err();
    assert_eq!(refused.code, PdfToolErrorCode::Io);
    assert!(
        refused.message.contains("audit persistence also failed"),
        "{refused}"
    );
}
