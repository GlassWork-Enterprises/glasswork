use std::collections::HashMap;

use serde::Deserialize;

use super::gr::{analyze_eval_chunks, eval_chunk_indexed, GrAnalysis, GrChunk};
use super::gr_local_embed::{self, LOCAL_EMBEDDING_MODEL};
use super::gr_text::stable_content_hash;

mod benchmark;
use benchmark::EmbedRole;

const DEFAULT_RETRIEVAL_LIMIT: usize = 8;
const FIXTURE: &str = include_str!("../../evals/gr_retrieval.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrEvalSuite {
    pub cases: Vec<GrEvalCase>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrEvalCase {
    pub id: String,
    /// Index every chunk (and each query) with the deterministic local hash
    /// embedder so the dense-ranker fusion and gating code paths run without
    /// network access. Proves nothing semantic — that is the live suite.
    #[serde(default)]
    pub use_hash_embeddings: bool,
    /// Needs a real semantic embedding model, so the case only runs in the
    /// `#[ignore]` live suite keyed on GR_EVAL_EMBEDDING_MODEL and
    /// never in the default network-free run.
    #[serde(default)]
    pub semantic_only: bool,
    pub sources: Vec<GrEvalSource>,
    pub questions: Vec<GrEvalQuestion>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrEvalSource {
    pub id: String,
    pub title: String,
    pub locator: String,
    /// Single-chunk sources set `content`; multi-chunk sources (stitching
    /// cases) set `chunks` in reading order instead.
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub chunks: Vec<String>,
    /// Simulates a vector left behind by a different embedding model: stored
    /// under mismatched dimensions, it must contribute nothing to ranking.
    #[serde(default)]
    pub stale_embedding: Option<GrEvalStaleEmbedding>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrEvalStaleEmbedding {
    pub text: String,
    pub dimensions: usize,
}

impl GrEvalSource {
    fn chunk_contents(&self) -> Vec<String> {
        match (&self.content, self.chunks.is_empty()) {
            (Some(content), true) => vec![content.clone()],
            (None, false) => self.chunks.clone(),
            _ => panic!(
                "eval source {} must set exactly one of content or chunks",
                self.id
            ),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrEvalQuestion {
    pub id: String,
    pub query: String,
    #[serde(default)]
    pub selected_source_ids: Vec<String>,
    #[serde(default)]
    pub expect_unsupported: bool,
    pub expected_top_source_id: Option<String>,
    #[serde(default)]
    pub required_source_ids: Vec<String>,
    #[serde(default)]
    pub forbidden_source_ids: Vec<String>,
    #[serde(default)]
    pub expected_terms: Vec<String>,
    /// Terms that must survive into the packed (stitched) evidence text.
    #[serde(default)]
    pub expected_packed_terms: Vec<String>,
    /// Terms that must appear in the chunk-scoped citation excerpts.
    #[serde(default)]
    pub expected_excerpt_terms: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct GrEvalReport {
    pub case_results: Vec<GrEvalCaseResult>,
}

#[derive(Debug)]
pub(crate) struct GrEvalCaseResult {
    pub case_id: String,
    pub question_results: Vec<GrEvalQuestionResult>,
}

#[derive(Debug)]
pub(crate) struct GrEvalQuestionResult {
    pub question_id: String,
    pub passed: bool,
    pub failures: Vec<String>,
    pub retrieved_source_ids: Vec<String>,
    pub answer: String,
}

impl GrEvalReport {
    pub(crate) fn passed(&self) -> bool {
        self.case_results
            .iter()
            .flat_map(|case| &case.question_results)
            .all(|question| question.passed)
    }

    pub(crate) fn summary(&self) -> String {
        let mut lines = Vec::new();
        for case in &self.case_results {
            for question in &case.question_results {
                if question.passed {
                    continue;
                }
                lines.push(format!(
                    "{} / {} failed: {} | retrieved: {:?} | answer: {}",
                    case.case_id,
                    question.question_id,
                    question.failures.join("; "),
                    question.retrieved_source_ids,
                    question.answer
                ));
            }
        }
        if lines.is_empty() {
            "Grounded Research eval suite passed.".to_string()
        } else {
            lines.join("\n")
        }
    }
}

type QueryEmbedder<'a> = Box<dyn Fn(&str) -> Vec<f32> + 'a>;
type SemanticEmbedder<'a> = dyn Fn(EmbedRole, &[String]) -> Vec<Vec<f32>> + 'a;

/// Per-case dense-retrieval inputs: chunk vectors keyed by chunk id plus a
/// query embedder, both under one model name — mirroring what
/// `query_embedding_if_indexed` hands the panel path.
struct CaseEmbeddings<'a> {
    model: String,
    records: HashMap<String, Vec<f32>>,
    embed_query: QueryEmbedder<'a>,
}

pub(crate) fn load_default_suite() -> GrEvalSuite {
    serde_json::from_str(FIXTURE).expect("Grounded Research eval fixture should parse")
}

pub(crate) fn run_default_suite() -> GrEvalReport {
    run_suite(&load_default_suite())
}

/// The deterministic, network-free suite: every case except `semanticOnly`
/// ones, with the hash embedder standing in for a dense model where a case
/// asks for it.
pub(crate) fn run_suite(suite: &GrEvalSuite) -> GrEvalReport {
    let case_results = suite
        .cases
        .iter()
        .filter(|case| !case.semantic_only)
        .map(|case| {
            let chunks = case_chunks(case);
            let embeddings = case
                .use_hash_embeddings
                .then(|| hash_case_embeddings(case, &chunks));
            run_case(case, &chunks, embeddings.as_ref())
        })
        .collect();

    GrEvalReport { case_results }
}

/// The live suite: only `semanticOnly` cases, embedded with a real model via
/// the caller-provided embedder. Network-bound; runs behind `#[ignore]`.
pub(crate) fn run_semantic_suite(
    suite: &GrEvalSuite,
    model: &str,
    embed: &SemanticEmbedder<'_>,
) -> GrEvalReport {
    let case_results = suite
        .cases
        .iter()
        .filter(|case| case.semantic_only)
        .map(|case| {
            let chunks = case_chunks(case);
            let inputs = chunks.iter().map(chunk_embedding_input).collect::<Vec<_>>();
            let vectors = embed(EmbedRole::Document, &inputs);
            assert_eq!(
                vectors.len(),
                chunks.len(),
                "live embedder must return one vector per chunk"
            );
            let embeddings = CaseEmbeddings {
                model: model.to_string(),
                records: chunks
                    .iter()
                    .zip(vectors)
                    .map(|(chunk, vector)| (chunk.id.clone(), vector))
                    .collect(),
                embed_query: Box::new(move |query| {
                    embed(EmbedRole::Query, &[query.to_string()])
                        .pop()
                        .expect("live embedder must return a query vector")
                }),
            };
            run_case(case, &chunks, Some(&embeddings))
        })
        .collect();

    GrEvalReport { case_results }
}

fn run_case(
    case: &GrEvalCase,
    chunks: &[GrChunk],
    embeddings: Option<&CaseEmbeddings>,
) -> GrEvalCaseResult {
    let question_results = case
        .questions
        .iter()
        .map(|question| {
            let scoped_chunks = scoped_chunks(chunks, &question.selected_source_ids);
            let query_vector =
                embeddings.map(|embeddings| (embeddings.embed_query)(&question.query));
            let empty_records = HashMap::new();
            let analysis = analyze_eval_chunks(
                &question.query,
                "ask",
                scoped_chunks,
                DEFAULT_RETRIEVAL_LIMIT,
                match (embeddings, &query_vector) {
                    (Some(embeddings), Some(vector)) => {
                        Some((embeddings.model.as_str(), vector.as_slice()))
                    }
                    _ => None,
                },
                embeddings
                    .map(|embeddings| &embeddings.records)
                    .unwrap_or(&empty_records),
            );
            score_question(question, analysis)
        })
        .collect();

    GrEvalCaseResult {
        case_id: case.id.clone(),
        question_results,
    }
}

fn case_chunks(case: &GrEvalCase) -> Vec<GrChunk> {
    case.sources
        .iter()
        .flat_map(|source| {
            let contents = source.chunk_contents();
            // One version hash per source, as in ingestion, so adjacent
            // chunks satisfy the same-version stitching check.
            let version_hash = stable_content_hash(&contents.join("\n\n"));
            contents
                .into_iter()
                .enumerate()
                .map(|(index, content)| {
                    eval_chunk_indexed(
                        &case.id,
                        &source.id,
                        &source.title,
                        &source.locator,
                        &content,
                        index as i64,
                        version_hash.clone(),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Use ingestion's envelope so the eval measures the same input text.
fn chunk_embedding_input(chunk: &GrChunk) -> String {
    crate::gr::embed::chunk_embedding_input(chunk)
}

fn hash_case_embeddings<'a>(case: &GrEvalCase, chunks: &[GrChunk]) -> CaseEmbeddings<'a> {
    let stale_by_source = case
        .sources
        .iter()
        .filter_map(|source| {
            source
                .stale_embedding
                .as_ref()
                .map(|stale| (source.id.as_str(), stale))
        })
        .collect::<HashMap<_, _>>();
    let records = chunks
        .iter()
        .map(|chunk| {
            let vector = match stale_by_source.get(chunk.source_id.as_str()) {
                Some(stale) => {
                    let mut vector = gr_local_embed::embed_text(&stale.text);
                    vector.truncate(stale.dimensions);
                    vector
                }
                None => gr_local_embed::embed_text(&chunk_embedding_input(chunk)),
            };
            (chunk.id.clone(), vector)
        })
        .collect();

    CaseEmbeddings {
        model: LOCAL_EMBEDDING_MODEL.to_string(),
        records,
        embed_query: Box::new(gr_local_embed::embed_text),
    }
}

fn scoped_chunks(chunks: &[GrChunk], selected_source_ids: &[String]) -> Vec<GrChunk> {
    if selected_source_ids.is_empty() {
        return chunks.to_vec();
    }

    chunks
        .iter()
        .filter(|chunk| selected_source_ids.contains(&chunk.source_id))
        .cloned()
        .collect()
}

fn score_question(question: &GrEvalQuestion, analysis: GrAnalysis) -> GrEvalQuestionResult {
    let retrieved_source_ids = analysis
        .citations
        .iter()
        .map(|citation| citation.source_id.clone())
        .collect::<Vec<_>>();
    let mut failures = Vec::new();

    if question.expect_unsupported {
        if !analysis.unsupported || !analysis.citations.is_empty() {
            failures.push("expected unsupported answer with no citations".to_string());
        }
    } else if analysis.unsupported || analysis.citations.is_empty() {
        failures.push("expected supported answer with citations".to_string());
    }

    if let Some(expected_top_source_id) = &question.expected_top_source_id {
        let actual_top = retrieved_source_ids.first();
        if actual_top != Some(expected_top_source_id) {
            failures.push(format!(
                "expected top source {expected_top_source_id}, got {:?}",
                actual_top
            ));
        }
    }

    for required_source_id in &question.required_source_ids {
        if !retrieved_source_ids.contains(required_source_id) {
            failures.push(format!("missing required source {required_source_id}"));
        }
    }

    for forbidden_source_id in &question.forbidden_source_ids {
        if retrieved_source_ids.contains(forbidden_source_id) {
            failures.push(format!("included forbidden source {forbidden_source_id}"));
        }
    }

    let excerpts = analysis
        .citations
        .iter()
        .map(|citation| citation.excerpt.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    let answer_and_evidence = format!("{}\n{}", analysis.answer.to_lowercase(), excerpts);

    for expected_term in &question.expected_terms {
        if !answer_and_evidence.contains(&expected_term.to_lowercase()) {
            failures.push(format!("missing expected term {expected_term:?}"));
        }
    }

    for expected_excerpt_term in &question.expected_excerpt_terms {
        if !excerpts.contains(&expected_excerpt_term.to_lowercase()) {
            failures.push(format!(
                "missing expected excerpt term {expected_excerpt_term:?}"
            ));
        }
    }

    let packed_texts = analysis
        .evidence_set
        .selected
        .iter()
        .filter_map(|item| item.packed_text.as_deref())
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    for expected_packed_term in &question.expected_packed_terms {
        if !packed_texts.contains(&expected_packed_term.to_lowercase()) {
            failures.push(format!(
                "missing expected packed term {expected_packed_term:?}"
            ));
        }
    }

    GrEvalQuestionResult {
        question_id: question.id.clone(),
        passed: failures.is_empty(),
        failures,
        retrieved_source_ids,
        answer: analysis.answer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_gr_eval_suite_passes() {
        let report = run_default_suite();
        assert!(report.passed(), "{}", report.summary());
    }

    #[test]
    fn default_suite_runs_the_deterministic_dense_and_stitching_families() {
        let case_ids = run_default_suite()
            .case_results
            .iter()
            .map(|case| case.case_id.clone())
            .collect::<Vec<_>>();
        for expected in [
            "dense_tiebreak_hash_embeddings",
            "dense_tiebreak_lexical_baseline",
            "mixed_model_no_contamination",
            "adjacent_chunk_stitching",
        ] {
            assert!(
                case_ids.contains(&expected.to_string()),
                "missing {expected}"
            );
        }
    }

    #[test]
    fn semantic_only_cases_never_run_in_the_default_suite() {
        let suite = load_default_suite();
        let semantic_case_ids = suite
            .cases
            .iter()
            .filter(|case| case.semantic_only)
            .map(|case| case.id.clone())
            .collect::<Vec<_>>();
        assert!(
            !semantic_case_ids.is_empty(),
            "fixture should keep at least one semanticOnly paraphrase case"
        );

        let default_case_ids = run_suite(&suite)
            .case_results
            .iter()
            .map(|case| case.case_id.clone())
            .collect::<Vec<_>>();
        for semantic_case_id in &semantic_case_ids {
            assert!(!default_case_ids.contains(semantic_case_id));
        }
    }

    /// Live semantic retrieval suite. Opt in with:
    ///
    /// ```sh
    /// GR_EVAL_EMBEDDING_MODEL=ollama:nomic-embed-text \
    ///   cargo test semantic_only_suite_passes_with_live_embeddings --lib -- --ignored
    /// ```
    ///
    /// Explicit OpenAI choices read OPENAI_API_KEY or the key saved in Settings.
    /// Local choices never read cloud credentials. Prefixes and truncation use
    /// the same explicit GR_EVAL_* configuration as the pooled benchmark.
    #[test]
    #[ignore = "network-bound; set GR_EVAL_EMBEDDING_MODEL and run with --ignored"]
    fn semantic_only_suite_passes_with_live_embeddings() {
        let config = benchmark::BenchmarkConfig::from_env().expect("valid eval configuration");
        let client = benchmark::LiveEmbedder::new(&config).expect("eval runtime available");
        let embed = |role, inputs: &[String]| {
            client
                .embed_for_suite(role, inputs)
                .expect("live embedding request should succeed")
        };

        let report = run_semantic_suite(&load_default_suite(), &config.model, &embed);
        assert!(report.passed(), "{}", report.summary());
    }
}
