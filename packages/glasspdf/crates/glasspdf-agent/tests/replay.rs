//! Semantic replay from an audit trail: what a host's traces and its
//! stored bytes let a third party prove about a publication. For each
//! `save_pdf` in the committed cassettes, the traces name the source that
//! was opened and the transaction that was applied; replaying that
//! transaction on the source with the public core and comparing the
//! replay with the published bytes must give the verdict `save_pdf`
//! reported. Tampering with the published bytes or with the traced
//! transaction must fail it.
//!
//! A publication whose revision came from more than one transaction is
//! not replayed here: its intermediate revisions were never published, and
//! a replay of the first transaction has other bytes than the one the
//! second was applied to (PDFium's random trailer `/ID`), so the second's
//! revision guard cannot hold. `save_pdf` re-derived its last transaction
//! from the kept base before publishing it.

#[allow(dead_code)]
mod common;

use std::sync::Arc;

use glasspdf_agent::conformance::{cassettes, Cassette, CassetteHooks};
use glasspdf_core::{verify_transaction_with_hooks, PdfDocument, PdfTransaction};
use serde_json::{json, Value};

/// A publication as the host's traces and stores describe it.
struct Publication {
    cassette: Cassette,
    source: Vec<u8>,
    /// The committed transactions on the saved handle, in order.
    transactions: Vec<PdfTransaction>,
    output: Vec<u8>,
    /// `save_pdf`'s `completion`.
    completion: String,
}

/// Every successful save in every committed cassette, read back from the
/// host's traces and stores alone; `None` without PDFium.
fn publications() -> Option<Vec<Publication>> {
    let mut found = Vec::new();
    for cassette in cassettes().unwrap() {
        let run = common::run(&cassette)?;
        let host = run.server.host();
        let succeeded = |index: usize| host.traces[index].result.get("error").is_none();
        let mut outputs = host.outputs.iter();
        for (index, trace) in host.traces.iter().enumerate() {
            if trace.tool != "save_pdf" || !succeeded(index) {
                continue;
            }
            let pdf_id = &trace.request["pdf_id"];
            let opened = (0..index)
                .find(|&earlier| {
                    host.traces[earlier].tool == "open_pdf"
                        && host.traces[earlier].result["pdf_id"] == *pdf_id
                })
                .expect("a saved handle was opened");
            let source = &host.traces[opened].request["source"];
            let transactions = (opened..index)
                .filter(|&earlier| {
                    host.traces[earlier].tool == "apply_pdf_edits"
                        && host.traces[earlier].request["pdf_id"] == *pdf_id
                        && succeeded(earlier)
                })
                .map(|earlier| {
                    serde_json::from_value(host.traces[earlier].request["transaction"].clone())
                        .unwrap()
                })
                .collect();
            found.push(Publication {
                cassette: cassette.clone(),
                source: host.sources[source.as_str().unwrap()].clone(),
                transactions,
                output: outputs.next().expect("a save published").1.clone(),
                completion: trace.result["completion"].as_str().unwrap().to_string(),
            });
        }
    }
    Some(found)
}

fn replay(publication: &Publication, transaction: &PdfTransaction, output: &[u8]) -> Value {
    let hooks = Arc::new(CassetteHooks::new(&publication.cassette.host));
    let report =
        verify_transaction_with_hooks(&publication.source, transaction, output, hooks).unwrap();
    serde_json::to_value(report).unwrap()
}

/// Each publication of one transaction re-derives from its trace with the
/// verdict `save_pdf` reported. The publications of no transaction and of
/// two are named, so neither exclusion goes stale unnoticed.
#[test]
fn every_single_transaction_publication_re_derives_from_its_trace() {
    let Some(publications) = publications() else {
        return;
    };
    let mut replayed = Vec::new();
    let mut not_replayed = Vec::new();
    for publication in &publications {
        let name = publication.cassette.name.as_str();
        let [transaction] = publication.transactions.as_slice() else {
            not_replayed.push((name, publication.transactions.len()));
            continue;
        };
        let report = replay(publication, transaction, &publication.output);
        let expected = match publication.completion.as_str() {
            "verified" => "passed",
            "incomplete" => "incomplete",
            other => panic!("{name}: a one-transaction save reported {other}"),
        };
        assert_eq!(report["status"], expected, "{name}: {report:#}");
        assert_eq!(report["differences"], json!([]), "{name}");
        replayed.push(name);
    }
    assert_eq!(
        replayed,
        [
            "fill-form",
            "flat-overlay",
            "annotate-verify-save",
            "stale-refusal"
        ]
    );
    // refusals publishes its unedited handle; redact-incomplete overlays,
    // then redacts: two transactions.
    assert_eq!(not_replayed, [("redact-incomplete", 2), ("refusals", 0)]);
}

/// The W-9 fill's replay fails on published bytes that are cut short or
/// carry another value, and on a traced transaction whose value was
/// changed; each failure names what differs.
#[test]
fn a_tampered_publication_or_trace_fails_its_replay() {
    let Some(publications) = publications() else {
        return;
    };
    let fill = publications
        .iter()
        .find(|publication| publication.cassette.name == "fill-form")
        .unwrap();
    let transaction = &fill.transactions[0];
    let differences = |report: &Value| report["differences"].to_string();

    let truncated = replay(fill, transaction, &fill.output[..fill.output.len() / 2]);
    assert_eq!(truncated["status"], "failed", "{truncated:#}");
    assert!(
        differences(&truncated).contains("does not open"),
        "{truncated:#}"
    );

    let tampered_value = |transaction: &PdfTransaction| {
        let mut value = serde_json::to_value(transaction).unwrap();
        let fields = value["edits"][0]["fields"].as_object_mut().unwrap();
        let name = fields
            .keys()
            .find(|name| name.ends_with("f1_01[0]"))
            .unwrap()
            .clone();
        fields.insert(name, json!("Tampered Name"));
        serde_json::from_value::<PdfTransaction>(value).unwrap()
    };
    let (other, _) = PdfDocument::open(fill.source.clone())
        .unwrap()
        .apply(&tampered_value(transaction))
        .unwrap();
    let other_value = replay(fill, transaction, &other.bytes().unwrap());
    assert_eq!(other_value["status"], "failed", "{other_value:#}");
    assert!(
        differences(&other_value).contains("Tampered Name"),
        "{other_value:#}"
    );

    let traced = replay(fill, &tampered_value(transaction), &fill.output);
    assert_eq!(traced["status"], "failed", "{traced:#}");
    assert!(differences(&traced).contains("f1_01[0]"), "{traced:#}");
}
