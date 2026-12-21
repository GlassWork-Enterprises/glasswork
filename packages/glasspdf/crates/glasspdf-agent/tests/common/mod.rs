//! The in-memory host the cassette, replay and conformance suites run the
//! committed cassettes through: it serves the cassette's corpus files and
//! nothing else, stamps the cassette's clock and ids, authorizes every
//! call, and keeps every publication and trace.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glasspdf_agent::conformance::{outcome, run_cassette, Cassette, CassetteHooks, CassetteStep};
use glasspdf_agent::*;
use glasspdf_core::{PdfHooks, PdfRevision};
use serde_json::Value;

pub struct CassetteHost {
    pub sources: BTreeMap<String, Vec<u8>>,
    pub hooks: Arc<CassetteHooks>,
    pub outputs: Vec<(PdfToolIntent, Vec<u8>)>,
    pub traces: Vec<PdfToolTrace>,
}

impl PdfToolHost for CassetteHost {
    fn authorize(&mut self, _intent: &PdfToolIntent) -> Result<(), String> {
        Ok(())
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        self.sources
            .get(reference)
            .cloned()
            .ok_or_else(|| format!("this host serves no source {reference:?}"))
    }
    fn write_output(
        &mut self,
        intent: &PdfToolIntent,
        bytes: &[u8],
    ) -> Result<PdfOutputRef, String> {
        self.outputs.push((intent.clone(), bytes.to_vec()));
        Ok(PdfOutputRef {
            reference: intent
                .destination
                .clone()
                .unwrap_or_else(|| format!("memory://out/{}", self.outputs.len())),
            revision: PdfRevision::of(bytes),
        })
    }
    fn record_trace(&mut self, trace: &PdfToolTrace) -> Result<(), String> {
        self.traces.push(trace.clone());
        Ok(())
    }
    fn hooks(&self) -> Arc<dyn PdfHooks> {
        self.hooks.clone()
    }
}

/// `glasspdf-core`'s corpus directory, which cassette sources name paths in.
pub fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../glasspdf-core/fixtures/pdf")
}

pub fn corpus(path: &str) -> Vec<u8> {
    std::fs::read(corpus_dir().join(path)).unwrap_or_else(|error| panic!("corpus {path}: {error}"))
}

/// A server whose host serves `cassette`'s sources and stamps its hooks.
pub fn server(cassette: &Cassette) -> PdfToolServer<CassetteHost> {
    let host = CassetteHost {
        sources: cassette
            .host
            .sources
            .iter()
            .map(|(reference, path)| (reference.clone(), corpus(path)))
            .collect(),
        hooks: Arc::new(CassetteHooks::new(&cassette.host)),
        outputs: Vec::new(),
        traces: Vec::new(),
    };
    PdfToolServer::with_session_id(host, PdfToolLimits::default(), cassette.session_id.clone())
}

/// Whether to re-record goldens (`GLASSPDF_UPDATE_GOLDENS=1`). Refused in
/// CI, where a re-recorded golden would pass whatever the tools returned.
pub fn updating_goldens() -> bool {
    let updating = std::env::var_os("GLASSPDF_UPDATE_GOLDENS").is_some_and(|value| value == "1");
    assert!(
        !(updating && std::env::var_os("CI").is_some_and(|value| value == "true")),
        "GLASSPDF_UPDATE_GOLDENS=1 re-records goldens; never set it in CI"
    );
    updating
}

/// One run of a cassette through the server.
pub struct Run {
    /// The steps as a cassette records them: results normalized.
    pub steps: Vec<CassetteStep>,
    /// Each call's request as sent (every `$ref` resolved) and its outcome,
    /// unnormalized.
    pub calls: Vec<(Value, Value)>,
    pub server: PdfToolServer<CassetteHost>,
}

/// Run `cassette` through a fresh server, or `None` (having printed
/// Skipping) when PDFium is not bound.
pub fn run(cassette: &Cassette) -> Option<Run> {
    let mut server = server(cassette);
    let mut calls = Vec::new();
    let steps = run_cassette(cassette, |tool, request| {
        let result = outcome(&server.call(tool, request.clone()));
        calls.push((request, result.clone()));
        result
    })
    .unwrap_or_else(|problem| panic!("{problem}"));
    if calls
        .iter()
        .any(|(_, result)| result["error"]["code"] == "backend_unavailable")
    {
        eprintln!(
            "Skipping cassette {}: PDFium is not bound (set GLASSPDF_PDFIUM_LIB_DIR)",
            cassette.name
        );
        return None;
    }
    Some(Run {
        steps,
        calls,
        server,
    })
}
