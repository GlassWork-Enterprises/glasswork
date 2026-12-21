//! The committed keyless cassettes, run through `PdfToolServer` against
//! the real PDFium and compared with their golden results. A run that
//! finds no PDFium prints `Skipping` (which the SDK workflow fails on).
//!
//! After an intended change, re-record with
//! `GLASSPDF_UPDATE_GOLDENS=1 cargo test -p glasspdf-agent --all-features
//! --test cassettes` and read the diff of `cassettes/` before committing.

#[allow(dead_code)]
mod common;

use std::path::Path;

use glasspdf_agent::conformance::{cassette_diff, cassettes, Cassette, CASSETTE_NAMES};
use glasspdf_core::PdfRevision;
use serde_json::json;

fn cassette_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("cassettes")
        .join(format!("{name}.json"))
}

/// Each cassette's results equal its golden. Each run also holds what a
/// golden cannot show: the host recorded one trace per call carrying
/// exactly the request sent (any `password` value redacted, and no trace
/// holding it) and the outcome returned, and each save published bytes
/// whose hash is the content hash it returned.
#[test]
fn every_committed_cassette_replays_to_its_golden() {
    let update = common::updating_goldens();
    let mut failures = Vec::new();
    for cassette in cassettes().unwrap() {
        let Some(run) = common::run(&cassette) else {
            return;
        };
        let host = run.server.host();
        assert_eq!(host.traces.len(), run.calls.len(), "{}", cassette.name);
        for ((step, (request, result)), trace) in
            cassette.steps.iter().zip(&run.calls).zip(&host.traces)
        {
            assert_eq!(trace.tool, step.tool, "{}", cassette.name);
            let mut sent = request.clone();
            if let Some(password) = sent.get_mut("password") {
                let secret = password.to_string();
                assert!(
                    !serde_json::to_string(&host.traces)
                        .unwrap()
                        .contains(&secret),
                    "{}: a trace holds the password a request sent",
                    cassette.name
                );
                *password = json!("[redacted]");
            }
            assert_eq!(trace.request, sent, "{}", cassette.name);
            assert_eq!(&trace.result, result, "{}", cassette.name);
        }
        let saved: Vec<&serde_json::Value> = run
            .calls
            .iter()
            .map(|(_, result)| result)
            .filter(|result| result.get("output").is_some())
            .collect();
        assert_eq!(saved.len(), host.outputs.len(), "{}", cassette.name);
        for (result, (_, bytes)) in saved.iter().zip(&host.outputs) {
            assert_eq!(
                json!(PdfRevision::of(bytes).content_hash),
                result["content_hash"],
                "{}",
                cassette.name
            );
        }
        if update {
            let recorded = Cassette {
                steps: run.steps,
                ..cassette
            };
            let text = serde_json::to_string_pretty(&recorded).unwrap() + "\n";
            std::fs::write(cassette_path(&recorded.name), text).unwrap();
            continue;
        }
        let lines = cassette_diff(&cassette.steps, &run.steps);
        if !lines.is_empty() {
            let shown = lines.len().min(40);
            failures.push(format!(
                "cassette {} differs from its golden ({} value(s)):\n  {}{}",
                cassette.name,
                lines.len(),
                lines[..shown].join("\n  "),
                if shown < lines.len() { "\n  ..." } else { "" }
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{}\nAfter an intended change, re-record with GLASSPDF_UPDATE_GOLDENS=1 and read the \
         diff.",
        failures.join("\n")
    );
}

/// Every file in `cassettes/` is a listed cassette, so none goes unrun,
/// and every source a cassette names is a corpus file.
#[test]
fn every_cassette_file_is_listed_and_names_corpus_sources() {
    let mut files: Vec<String> =
        std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("cassettes"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
    files.sort();
    let mut listed: Vec<String> = CASSETTE_NAMES
        .iter()
        .map(|name| format!("{name}.json"))
        .collect();
    listed.sort();
    assert_eq!(files, listed);
    for cassette in cassettes().unwrap() {
        assert!(!cassette.steps.is_empty(), "{}", cassette.name);
        for path in cassette.host.sources.values() {
            assert!(
                common::corpus_dir().join(path).is_file(),
                "{}: {path} is not a corpus file",
                cassette.name
            );
        }
    }
}
