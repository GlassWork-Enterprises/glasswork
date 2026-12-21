//! Opt-in dense retrieval benchmark. This deliberately scores the embedding
//! model before hybrid fusion, evidence packing, or answer generation. The
//! deterministic product-regression suite in the parent module is unchanged.

use std::collections::{BTreeMap, HashSet};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::super::{gr_local_embed, gr_text::stable_content_hash};
use crate::llm::local_embeddings::LocalEmbeddingClient;

const FIXTURE: &str = include_str!("../../../evals/gr_semantic_retrieval.json");
const DOCUMENT_BATCH_SIZE: usize = 32;
type BatchEmbedder<'a> = dyn Fn(EmbedRole, &[String]) -> Result<Vec<Vec<f32>>, String> + 'a;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmbedRole {
    Document,
    Query,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RuntimeChoice {
    Hash,
    Ollama(String),
    OpenAi(String),
    LlamaCpp(String),
}

fn runtime_choice(model: &str) -> Result<RuntimeChoice, String> {
    let model = model.trim();
    if matches!(model, "hash" | "local:hash") || model == gr_local_embed::LOCAL_EMBEDDING_MODEL {
        return Ok(RuntimeChoice::Hash);
    }
    if let Some(tag) = model
        .strip_prefix("ollama:")
        .filter(|tag| !tag.trim().is_empty())
    {
        return Ok(RuntimeChoice::Ollama(tag.to_string()));
    }
    if let Some(name) = model
        .strip_prefix("openai:")
        .filter(|name| !name.trim().is_empty())
    {
        return Ok(RuntimeChoice::OpenAi(name.to_string()));
    }
    if let Some(name) = model
        .strip_prefix("native:")
        .filter(|name| !name.trim().is_empty())
    {
        return Ok(RuntimeChoice::LlamaCpp(name.to_string()));
    }
    // Preserve the original live-suite spellings without treating unknown
    // local model identifiers as permission to send text to OpenAI.
    if matches!(
        model,
        "text-embedding-3-small" | "text-embedding-3-large" | "text-embedding-ada-002"
    ) {
        return Ok(RuntimeChoice::OpenAi(model.to_string()));
    }
    Err(format!(
        "unsupported eval model {model:?}; use hash, ollama:<tag>, native:<id>, or openai:<model>"
    ))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BenchmarkConfig {
    pub model: String,
    query_prefix: String,
    document_prefix: String,
    stored_dimensions: Option<usize>,
    /// Supplied provenance, never inferred from a mutable model tag.
    model_revision: Option<String>,
    runtime_version: Option<String>,
    native_url: Option<String>,
}

impl BenchmarkConfig {
    pub(super) fn from_env() -> Result<Self, String> {
        let model = std::env::var("GR_EVAL_EMBEDDING_MODEL").map_err(|_| {
            "set GR_EVAL_EMBEDDING_MODEL to hash, ollama:<tag>, native:<id>, or openai:<model>"
                .to_string()
        })?;
        runtime_choice(&model)?;
        let stored_dimensions = std::env::var("GR_EVAL_DIMENSIONS")
            .ok()
            .map(|value| {
                value
                    .parse::<usize>()
                    .map_err(|_| "GR_EVAL_DIMENSIONS must be a positive integer".to_string())
            })
            .transpose()?;
        if stored_dimensions == Some(0) {
            return Err("GR_EVAL_DIMENSIONS must be positive".to_string());
        }
        Ok(Self {
            model,
            query_prefix: std::env::var("GR_EVAL_QUERY_PREFIX").unwrap_or_default(),
            document_prefix: std::env::var("GR_EVAL_DOCUMENT_PREFIX").unwrap_or_default(),
            stored_dimensions,
            model_revision: std::env::var("GR_EVAL_MODEL_REVISION").ok(),
            runtime_version: std::env::var("GR_EVAL_RUNTIME_VERSION").ok(),
            native_url: std::env::var("GR_EVAL_NATIVE_URL").ok(),
        })
    }

    fn inputs(&self, role: EmbedRole, inputs: &[String]) -> Vec<String> {
        let prefix = match role {
            EmbedRole::Document => &self.document_prefix,
            EmbedRole::Query => &self.query_prefix,
        };
        inputs
            .iter()
            .map(|input| format!("{prefix}{input}"))
            .collect()
    }
}

pub(super) struct LiveEmbedder {
    config: BenchmarkConfig,
    choice: RuntimeChoice,
    runtime: tokio::runtime::Runtime,
    ollama: Option<LocalEmbeddingClient>,
    api_key: Option<String>,
    raw_dimensions: std::cell::Cell<Option<usize>>,
    native: Option<(reqwest::Client, reqwest::Url)>,
}

impl LiveEmbedder {
    pub(super) fn new(config: &BenchmarkConfig) -> Result<Self, String> {
        let choice = runtime_choice(&config.model)?;
        // Parse routing before any credentials or network clients are touched.
        let api_key = if matches!(choice, RuntimeChoice::OpenAi(_)) {
            Some(
                std::env::var("OPENAI_API_KEY")
                    .ok()
                    .filter(|key| !key.trim().is_empty())
                    .or_else(|| {
                        crate::storage::keychain::get_api_key("openai")
                            .ok()
                            .flatten()
                    })
                    .ok_or_else(|| {
                        "set OPENAI_API_KEY or save an OpenAI key in Settings".to_string()
                    })?,
            )
        } else {
            None
        };
        let ollama = if matches!(choice, RuntimeChoice::Ollama(_)) {
            Some(LocalEmbeddingClient::new().map_err(|error| error.to_string())?)
        } else {
            None
        };
        let native =
            if matches!(choice, RuntimeChoice::LlamaCpp(_)) {
                let url =
                    native_embeddings_url(config.native_url.as_deref().ok_or(
                        "llamacpp eval requires GR_EVAL_NATIVE_URL=http://127.0.0.1:<port>",
                    )?)?;
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(std::time::Duration::from_secs(120))
                    .connect_timeout(std::time::Duration::from_secs(3))
                    .build()
                    .map_err(|error| error.to_string())?;
                Some((client, url))
            } else {
                None
            };
        Ok(Self {
            config: config.clone(),
            choice,
            runtime: tokio::runtime::Runtime::new().map_err(|error| error.to_string())?,
            ollama,
            api_key,
            raw_dimensions: std::cell::Cell::new(None),
            native,
        })
    }

    pub(super) fn embed(
        &self,
        role: EmbedRole,
        inputs: &[String],
    ) -> Result<Vec<Vec<f32>>, String> {
        let inputs = self.config.inputs(role, inputs);
        let vectors = match &self.choice {
            RuntimeChoice::Hash => gr_local_embed::embed_texts(&inputs),
            RuntimeChoice::Ollama(tag) => self
                .runtime
                .block_on(
                    self.ollama
                        .as_ref()
                        .expect("Ollama client initialized")
                        .embed_texts(tag, &inputs),
                )
                .map_err(|error| error.to_string())?,
            RuntimeChoice::OpenAi(model) => {
                self.runtime
                    .block_on(crate::gr::embed::embed_texts_openai_with_key(
                        self.api_key.as_deref().expect("OpenAI key initialized"),
                        model,
                        &inputs,
                    ))?
            }
            RuntimeChoice::LlamaCpp(model) => self.runtime.block_on(async {
                let (client, url) = self.native.as_ref().expect("native client initialized");
                let response = client
                    .post(url.clone())
                    .json(&serde_json::json!({"model": model, "input": inputs}))
                    .send()
                    .await
                    .map_err(|error| error.to_string())?;
                if !response.status().is_success() {
                    return Err(format!(
                        "llama.cpp eval request failed with HTTP {}",
                        response.status()
                    ));
                }
                let response: serde_json::Value =
                    response.json().await.map_err(|error| error.to_string())?;
                parse_native_response(&response, inputs.len())
            })?,
        };
        // Also protects the legacy live suite, which does not use the pooled
        // runner's cross-batch checks.
        let width = validate_vectors(&vectors, inputs.len(), self.raw_dimensions.get())?;
        self.raw_dimensions.set(Some(width));
        Ok(vectors)
    }

    pub(super) fn embed_for_suite(
        &self,
        role: EmbedRole,
        inputs: &[String],
    ) -> Result<Vec<Vec<f32>>, String> {
        let mut vectors = self.embed(role, inputs)?;
        if let Some(dimensions) = self.config.stored_dimensions {
            normalize_truncate(&mut vectors, dimensions)?;
        }
        Ok(vectors)
    }
}

fn native_embeddings_url(base: &str) -> Result<reqwest::Url, String> {
    let mut url =
        reqwest::Url::parse(base).map_err(|_| "invalid GR_EVAL_NATIVE_URL".to_string())?;
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("GR_EVAL_NATIVE_URL must be an HTTP origin with a literal loopback host and no credentials, path, query, or fragment".to_string());
    }
    url.set_path("/v1/embeddings");
    Ok(url)
}

fn parse_native_response(
    value: &serde_json::Value,
    expected: usize,
) -> Result<Vec<Vec<f32>>, String> {
    let data = value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or("llama.cpp response is missing data")?;
    if data.len() != expected {
        return Err("llama.cpp response vector count mismatch".to_string());
    }
    let mut vectors = vec![None; expected];
    for record in data {
        let index = record
            .get("index")
            .and_then(serde_json::Value::as_u64)
            .and_then(|index| usize::try_from(index).ok())
            .filter(|index| *index < expected)
            .ok_or("llama.cpp response has a missing or invalid index")?;
        if vectors[index].is_some() {
            return Err("llama.cpp response has duplicate indexes".to_string());
        }
        let vector = record
            .get("embedding")
            .and_then(serde_json::Value::as_array)
            .ok_or("llama.cpp response is missing embedding")?
            .iter()
            .map(|value| {
                value
                    .as_f64()
                    .map(|value| value as f32)
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| {
                        "llama.cpp response contains a nonnumeric or nonfinite value".to_string()
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        vectors[index] = Some(vector);
    }
    let vectors = vectors
        .into_iter()
        .map(|vector| vector.ok_or_else(|| "llama.cpp response is missing an index".to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    validate_vectors(&vectors, expected, None)?;
    Ok(vectors)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Corpus {
    schema_version: u32,
    provenance: serde_json::Value,
    documents: Vec<Document>,
    questions: Vec<Question>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Document {
    id: String,
    title: String,
    locator: String,
    content: String,
    #[serde(default, rename = "provenance")]
    _provenance: Option<serde_json::Value>,
}

impl Document {
    fn input(&self) -> String {
        let chunk = super::super::gr::eval_chunk_indexed(
            "semantic_eval",
            &self.id,
            &self.title,
            &self.locator,
            &self.content,
            0,
            stable_content_hash(&self.content),
        );
        crate::gr::embed::chunk_embedding_input(&chunk)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Question {
    id: String,
    category: String,
    query: String,
    relevant_document_ids: Vec<String>,
}

impl Corpus {
    fn parse(fixture: &str) -> Result<Self, String> {
        let corpus: Self = serde_json::from_str(fixture).map_err(|error| error.to_string())?;
        if corpus.schema_version != 1 {
            return Err("unsupported semantic corpus schema".to_string());
        }
        if !corpus.provenance.is_object()
            || corpus
                .provenance
                .as_object()
                .is_none_or(|value| value.is_empty())
        {
            return Err("corpus must record provenance".to_string());
        }
        if corpus.documents.is_empty() || corpus.questions.is_empty() {
            return Err("corpus needs documents and questions".to_string());
        }
        let mut ids = HashSet::new();
        for document in &corpus.documents {
            if document.id.trim().is_empty() || !ids.insert(document.id.as_str()) {
                return Err(format!("empty or duplicate document id {:?}", document.id));
            }
            if [&document.title, &document.locator, &document.content]
                .iter()
                .any(|field| field.trim().is_empty())
            {
                return Err(format!("document {} has an empty field", document.id));
            }
        }
        let mut question_ids = HashSet::new();
        for question in &corpus.questions {
            if question.id.trim().is_empty() || !question_ids.insert(question.id.as_str()) {
                return Err(format!("empty or duplicate question id {:?}", question.id));
            }
            if question.query.trim().is_empty()
                || question.category.trim().is_empty()
                || question.relevant_document_ids.is_empty()
            {
                return Err(format!(
                    "question {} needs query, category and relevance labels",
                    question.id
                ));
            }
            let mut relevant = HashSet::new();
            for id in &question.relevant_document_ids {
                if !ids.contains(id.as_str()) || !relevant.insert(id) {
                    return Err(format!(
                        "question {} has unknown or duplicate relevance label {id}",
                        question.id
                    ));
                }
            }
        }
        Ok(corpus)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Metrics {
    questions: usize,
    top1: f64,
    mrr_at10: f64,
    recall_at5: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct QuestionResult {
    question_id: String,
    category: String,
    relevant_document_ids: Vec<String>,
    /// Top ten only. No input text or vectors are written into reports.
    ranked_document_ids: Vec<String>,
    top1: bool,
    reciprocal_rank_at10: f64,
    recall_at5: f64,
    latency_ms: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    schema_version: u32,
    benchmark: &'static str,
    started_at_unix_seconds: u64,
    fixture_sha256: String,
    corpus_provenance: serde_json::Value,
    configuration: BenchmarkConfig,
    document_input_format: &'static str,
    document_count: usize,
    document_batch_size: usize,
    min_document_words: usize,
    max_document_words: usize,
    raw_dimensions: usize,
    scored_dimensions: usize,
    document_embedding_ms: f64,
    first_document_batch_ms: f64,
    document_chunks_per_second: f64,
    query_latency_median_ms: f64,
    query_latency_p95_ms: f64,
    metrics: Metrics,
    categories: BTreeMap<String, Metrics>,
    questions: Vec<QuestionResult>,
}

fn validate_vectors(
    vectors: &[Vec<f32>],
    expected: usize,
    dimensions: Option<usize>,
) -> Result<usize, String> {
    if vectors.len() != expected || vectors.is_empty() {
        return Err(format!(
            "expected {expected} nonempty vectors, got {}",
            vectors.len()
        ));
    }
    let width = dimensions.unwrap_or(vectors[0].len());
    if width == 0 || vectors.iter().any(|vector| vector.len() != width) {
        return Err(
            "embedding dimensions are empty or inconsistent across inputs/batches/roles"
                .to_string(),
        );
    }
    if vectors
        .iter()
        .any(|vector| vector.iter().any(|value| !value.is_finite()) || norm(vector) == 0.0)
    {
        return Err("embedding contains a nonfinite value or zero norm".to_string());
    }
    Ok(width)
}

fn norm(vector: &[f32]) -> f64 {
    vector
        .iter()
        .map(|value| f64::from(*value).powi(2))
        .sum::<f64>()
        .sqrt()
}

fn normalize_truncate(vectors: &mut [Vec<f32>], dimensions: usize) -> Result<(), String> {
    for vector in vectors {
        if dimensions == 0 || dimensions > vector.len() {
            return Err(format!(
                "cannot truncate width {} to {dimensions}",
                vector.len()
            ));
        }
        vector.truncate(dimensions);
        let magnitude = norm(vector);
        if magnitude == 0.0 || !magnitude.is_finite() {
            return Err("truncation produced a zero or nonfinite norm".to_string());
        }
        for value in vector {
            *value = (f64::from(*value) / magnitude) as f32;
        }
    }
    Ok(())
}

fn score_question(
    question: &Question,
    ranked_document_ids: Vec<String>,
    latency_ms: f64,
) -> QuestionResult {
    let relevant = |id: &String| question.relevant_document_ids.contains(id);
    let first = ranked_document_ids.iter().take(10).position(relevant);
    QuestionResult {
        question_id: question.id.clone(),
        category: question.category.clone(),
        relevant_document_ids: question.relevant_document_ids.clone(),
        top1: ranked_document_ids.first().is_some_and(relevant),
        reciprocal_rank_at10: first.map_or(0.0, |index| 1.0 / (index + 1) as f64),
        recall_at5: ranked_document_ids
            .iter()
            .take(5)
            .filter(|id| relevant(id))
            .count() as f64
            / question.relevant_document_ids.len() as f64,
        ranked_document_ids: ranked_document_ids.into_iter().take(10).collect(),
        latency_ms,
    }
}

fn metrics(results: &[&QuestionResult]) -> Metrics {
    let count = results.len() as f64;
    Metrics {
        questions: results.len(),
        top1: results.iter().filter(|result| result.top1).count() as f64 / count,
        mrr_at10: results
            .iter()
            .map(|result| result.reciprocal_rank_at10)
            .sum::<f64>()
            / count,
        recall_at5: results.iter().map(|result| result.recall_at5).sum::<f64>() / count,
    }
}

fn percentile(values: &mut [f64], quantile: f64) -> f64 {
    values.sort_by(f64::total_cmp);
    values[((values.len() as f64 * quantile).ceil() as usize).saturating_sub(1)]
}

fn run_benchmark(
    fixture: &str,
    config: &BenchmarkConfig,
    embed: &BatchEmbedder<'_>,
) -> Result<Report, String> {
    let corpus = Corpus::parse(fixture)?;
    if corpus
        .provenance
        .get("authoredComplete")
        .and_then(serde_json::Value::as_bool)
        == Some(false)
    {
        return Err(
            "semantic corpus authorship is incomplete; freeze it before scoring".to_string(),
        );
    }
    let started_at_unix_seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_secs();
    let inputs = corpus
        .documents
        .iter()
        .map(Document::input)
        .collect::<Vec<_>>();
    let mut document_vectors = Vec::with_capacity(inputs.len());
    let mut raw_dimensions = None;
    let mut document_embedding_ms = 0.0;
    let mut first_document_batch_ms = 0.0;
    for batch in inputs.chunks(DOCUMENT_BATCH_SIZE) {
        let start = Instant::now();
        let vectors = embed(EmbedRole::Document, batch)?;
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        if document_vectors.is_empty() {
            first_document_batch_ms = elapsed;
        }
        document_embedding_ms += elapsed;
        raw_dimensions = Some(validate_vectors(&vectors, batch.len(), raw_dimensions)?);
        document_vectors.extend(vectors);
    }
    let raw_dimensions = raw_dimensions.expect("nonempty corpus validated");
    let scored_dimensions = config.stored_dimensions.unwrap_or(raw_dimensions);
    normalize_truncate(&mut document_vectors, scored_dimensions)?;
    let mut results = Vec::with_capacity(corpus.questions.len());
    for question in &corpus.questions {
        let start = Instant::now();
        let mut query_vectors = embed(EmbedRole::Query, std::slice::from_ref(&question.query))?;
        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
        validate_vectors(&query_vectors, 1, Some(raw_dimensions))?;
        normalize_truncate(&mut query_vectors, scored_dimensions)?;
        let query = &query_vectors[0];
        let mut ranked = corpus
            .documents
            .iter()
            .zip(&document_vectors)
            .map(|(document, vector)| {
                let cosine = query
                    .iter()
                    .zip(vector)
                    .map(|(left, right)| f64::from(*left) * f64::from(*right))
                    .sum::<f64>();
                (document.id.clone(), cosine)
            })
            .collect::<Vec<_>>();
        // Fixed identifier tie-break makes reports reproducible when a hash
        // collision or duplicate semantic scores occurs.
        ranked.sort_by(|(left_id, left_score), (right_id, right_score)| {
            right_score
                .total_cmp(left_score)
                .then_with(|| left_id.cmp(right_id))
        });
        results.push(score_question(
            question,
            ranked.into_iter().map(|(id, _)| id).collect(),
            latency_ms,
        ));
    }
    let mut grouped: BTreeMap<String, Vec<&QuestionResult>> = BTreeMap::new();
    for result in &results {
        grouped
            .entry(result.category.clone())
            .or_default()
            .push(result);
    }
    let categories = grouped
        .into_iter()
        .map(|(category, results)| (category, metrics(&results)))
        .collect();
    let metrics = metrics(&results.iter().collect::<Vec<_>>());
    let mut latencies = results
        .iter()
        .map(|result| result.latency_ms)
        .collect::<Vec<_>>();
    let words = corpus
        .documents
        .iter()
        .map(|document| document.content.split_whitespace().count())
        .collect::<Vec<_>>();
    Ok(Report {
        schema_version: 1,
        benchmark: "pooled-dense-cosine-v1",
        started_at_unix_seconds,
        fixture_sha256: stable_content_hash(fixture),
        corpus_provenance: corpus.provenance,
        configuration: config.clone(),
        document_input_format: "Title: {title}\nLocation: {locator}\n\n{content}",
        document_count: corpus.documents.len(),
        document_batch_size: DOCUMENT_BATCH_SIZE,
        min_document_words: *words.iter().min().expect("nonempty corpus"),
        max_document_words: *words.iter().max().expect("nonempty corpus"),
        raw_dimensions,
        scored_dimensions,
        document_embedding_ms,
        first_document_batch_ms,
        document_chunks_per_second: corpus.documents.len() as f64
            / (document_embedding_ms / 1000.0).max(f64::EPSILON),
        query_latency_median_ms: percentile(&mut latencies, 0.5),
        query_latency_p95_ms: percentile(&mut latencies, 0.95),
        metrics,
        categories,
        questions: results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> BenchmarkConfig {
        BenchmarkConfig {
            model: "hash".to_string(),
            query_prefix: String::new(),
            document_prefix: String::new(),
            stored_dimensions: None,
            model_revision: None,
            runtime_version: None,
            native_url: None,
        }
    }

    fn small_fixture() -> String {
        serde_json::json!({
            "schemaVersion": 1, "provenance": {"license": "Apache-2.0", "kind": "synthetic test"},
            "documents": [
                {"id":"a", "title":"A", "locator":"test:a", "content":"alpha"},
                {"id":"b", "title":"B", "locator":"test:b", "content":"beta"}
            ],
            "questions": [{"id":"q", "category":"paraphrase", "query":"first", "relevantDocumentIds":["a"]}]
        }).to_string()
    }

    #[test]
    fn corpus_has_valid_relevance_labels_and_provenance() {
        let corpus = Corpus::parse(FIXTURE).expect("committed corpus must validate");
        assert!(corpus.documents.len() >= 300);
        assert!(corpus.questions.len() >= 100);
        assert_eq!(corpus.provenance["authoredComplete"], true);
        let unique_queries = corpus
            .questions
            .iter()
            .map(|question| question.query.trim().to_lowercase())
            .collect::<HashSet<_>>();
        assert_eq!(
            unique_queries.len(),
            corpus.questions.len(),
            "query variants must be distinct"
        );
        let unique_contents = corpus
            .documents
            .iter()
            .map(|document| &document.content)
            .collect::<HashSet<_>>();
        assert_eq!(
            unique_contents.len(),
            corpus.documents.len(),
            "duplicate chunks inflate corpus size"
        );
        let mut authored = 0;
        let mut captured = 0;
        for document in &corpus.documents {
            let provenance = document
                ._provenance
                .as_ref()
                .expect("every committed chunk needs provenance");
            match provenance["kind"].as_str() {
                Some("synthetic") => {
                    authored += 1;
                    assert!(
                        (180..=260).contains(&document.content.split_whitespace().count()),
                        "authored chunk {} must stay realistic in length",
                        document.id
                    );
                }
                Some("repository-documentation") => {
                    captured += 1;
                    // Check the captured bytes, not mutable live repository
                    // files: unrelated documentation edits cannot break evals.
                    assert_eq!(
                        provenance["contentSha256"],
                        stable_content_hash(&document.content)
                    );
                }
                _ => panic!("unknown provenance kind for {}", document.id),
            }
        }
        assert_eq!(corpus.provenance["authoredDocuments"], authored);
        assert_eq!(corpus.provenance["repositoryDocuments"], captured);
    }

    #[test]
    fn corpus_rejects_duplicate_ids_and_dangling_labels() {
        for (pointer, value) in [
            ("/documents/1/id", "a"),
            ("/questions/0/relevantDocumentIds/0", "missing"),
        ] {
            let mut fixture: serde_json::Value = serde_json::from_str(&small_fixture()).unwrap();
            *fixture.pointer_mut(pointer).unwrap() = serde_json::json!(value);
            assert!(Corpus::parse(&fixture.to_string()).is_err());
        }
    }

    #[test]
    fn incomplete_corpus_cannot_be_scored() {
        let mut fixture: serde_json::Value = serde_json::from_str(&small_fixture()).unwrap();
        fixture["provenance"]["authoredComplete"] = serde_json::json!(false);
        let error = run_benchmark(&fixture.to_string(), &config(), &|_, _| {
            panic!("incomplete corpus must fail before embedding")
        })
        .unwrap_err();
        assert!(error.contains("incomplete"));
    }

    #[test]
    fn local_routes_never_resolve_as_openai() {
        assert_eq!(
            runtime_choice("native:eg2-q8").unwrap(),
            RuntimeChoice::LlamaCpp("eg2-q8".to_string())
        );
        assert_eq!(
            runtime_choice("ollama:embeddinggemma-2:270m-bf16-text").unwrap(),
            RuntimeChoice::Ollama("embeddinggemma-2:270m-bf16-text".to_string())
        );
        assert_eq!(runtime_choice("hash").unwrap(), RuntimeChoice::Hash);
        for model in [
            "local:unknown",
            "llamacpp:embeddinggemma-2",
            "ollama:",
            "embeddinggemma-2",
            "cloud:unknown",
        ] {
            assert!(runtime_choice(model).is_err(), "{model}");
        }
        assert_eq!(
            runtime_choice("text-embedding-3-small").unwrap(),
            RuntimeChoice::OpenAi("text-embedding-3-small".to_string())
        );
    }

    #[test]
    fn native_endpoint_is_literal_loopback_without_credentials_or_redirect_paths() {
        let mut native = config();
        native.model = "native:eg2-q8".to_string();
        let error = LiveEmbedder::new(&native)
            .err()
            .expect("native eval needs an explicit URL");
        assert!(error.contains("GR_EVAL_NATIVE_URL"));
        assert_eq!(
            native_embeddings_url("http://127.0.0.1:11436")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:11436/v1/embeddings"
        );
        assert!(native_embeddings_url("http://[::1]:8080").is_ok());
        for url in [
            "https://127.0.0.1:8080",
            "http://localhost:8080",
            "http://example.com",
            "http://192.168.1.2",
            "http://user:password@127.0.0.1",
            "http://127.0.0.1/proxy",
            "http://127.0.0.1?target=remote",
            "http://127.0.0.1#fragment",
        ] {
            assert!(native_embeddings_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn native_response_reorders_by_index_and_rejects_ambiguous_output() {
        let valid = serde_json::json!({"data": [
            {"index": 1, "embedding": [0.0, 1.0]},
            {"index": 0, "embedding": [1.0, 0.0]}
        ]});
        assert_eq!(
            parse_native_response(&valid, 2).unwrap(),
            vec![vec![1.0, 0.0], vec![0.0, 1.0]]
        );
        for (pointer, value) in [
            ("/data/1/index", serde_json::json!(1)),
            ("/data/1/index", serde_json::json!(2)),
            ("/data/1/index", serde_json::Value::Null),
            ("/data/1/embedding/0", serde_json::json!("1")),
            ("/data/1/embedding", serde_json::json!([1.0])),
            ("/data/1/embedding", serde_json::json!([0.0, 0.0])),
        ] {
            let mut invalid = valid.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert!(parse_native_response(&invalid, 2).is_err(), "{pointer}");
        }
        assert!(parse_native_response(&valid, 3).is_err());
        assert!(parse_native_response(&serde_json::json!({}), 1).is_err());
    }

    #[test]
    fn prefixes_follow_roles_without_rewriting_the_input() {
        let mut config = config();
        config.query_prefix = "query: ".to_string();
        config.document_prefix = "document: ".to_string();
        let input = vec!["unchanged text".to_string()];
        assert_eq!(
            config.inputs(EmbedRole::Document, &input),
            ["document: unchanged text"]
        );
        assert_eq!(
            config.inputs(EmbedRole::Query, &input),
            ["query: unchanged text"]
        );
        assert_eq!(self::config().inputs(EmbedRole::Query, &input), input);
    }

    #[test]
    fn metrics_respect_cutoffs_and_multiple_relevant_documents() {
        let question = Question {
            id: "q".to_string(),
            category: "test".to_string(),
            query: "q".to_string(),
            relevant_document_ids: vec!["b".to_string(), "f".to_string()],
        };
        let result = score_question(
            &question,
            ["a", "b", "c", "d", "e", "f"].map(str::to_string).to_vec(),
            1.0,
        );
        assert!(!result.top1);
        assert_eq!(result.reciprocal_rank_at10, 0.5);
        assert_eq!(result.recall_at5, 0.5);
        let absent = score_question(
            &question,
            (0..11)
                .map(|index| index.to_string())
                .chain(["b".to_string()])
                .collect(),
            1.0,
        );
        assert_eq!(absent.reciprocal_rank_at10, 0.0);
        assert_eq!(absent.ranked_document_ids.len(), 10);
        let summary = metrics(&[&result, &absent]);
        assert_eq!(summary.mrr_at10, 0.25);
        assert_eq!(summary.recall_at5, 0.25);
    }

    #[test]
    fn malformed_vectors_fail_instead_of_scoring_silently() {
        for vectors in [
            vec![],
            vec![vec![]],
            vec![vec![0.0, 0.0]],
            vec![vec![f32::NAN, 1.0]],
            vec![vec![f32::INFINITY, 1.0]],
        ] {
            assert!(validate_vectors(&vectors, 1, None).is_err());
        }
        assert!(validate_vectors(&[vec![1.0], vec![1.0, 2.0]], 2, None).is_err());
        assert!(validate_vectors(&[vec![1.0, 2.0]], 1, Some(3)).is_err());
        assert_eq!(validate_vectors(&[vec![1.0, 2.0]], 1, Some(2)).unwrap(), 2);
        let mut vectors = vec![vec![0.0, 1.0]];
        assert!(normalize_truncate(&mut vectors, 1).is_err());
        assert!(normalize_truncate(&mut [vec![1.0]], 2).is_err());
    }

    #[test]
    fn truncation_preserves_order_and_renormalizes_without_padding() {
        let mut vectors = vec![vec![3.0, 4.0, 9.0], vec![1.0, 0.0, 8.0]];
        normalize_truncate(&mut vectors, 2).unwrap();
        assert_eq!(vectors[0], vec![0.6, 0.8]);
        assert_eq!(vectors[1], vec![1.0, 0.0]);
        assert!(vectors
            .iter()
            .all(|vector| (norm(vector) - 1.0).abs() < 1e-6));
    }

    #[test]
    fn pooled_runner_uses_every_document_and_separate_query_role() {
        let embed = |role, inputs: &[String]| match role {
            EmbedRole::Document => {
                assert_eq!(
                    inputs,
                    [
                        "Title: A\nLocation: test:a\n\nalpha",
                        "Title: B\nLocation: test:b\n\nbeta"
                    ]
                );
                Ok(vec![vec![2.0, 0.0], vec![0.0, 1.0]])
            }
            EmbedRole::Query => {
                assert_eq!(inputs, ["first"]);
                Ok(vec![vec![1.0, 0.0]])
            }
        };
        let report = run_benchmark(&small_fixture(), &config(), &embed).unwrap();
        assert_eq!(report.metrics.top1, 1.0);
        assert_eq!(report.metrics.mrr_at10, 1.0);
        assert_eq!(report.questions[0].ranked_document_ids, ["a", "b"]);
        assert_eq!(report.fixture_sha256, stable_content_hash(&small_fixture()));
        let mismatch = |role, _: &[String]| {
            Ok(if role == EmbedRole::Document {
                vec![vec![1.0, 0.0], vec![0.0, 1.0]]
            } else {
                vec![vec![1.0]]
            })
        };
        assert!(run_benchmark(&small_fixture(), &config(), &mismatch).is_err());
    }

    /// Explicitly opt in; the benchmark reports quality instead of requiring
    /// every model to pass semantic assertions. No catalog choice is changed.
    #[test]
    #[ignore = "opt-in benchmark; set GR_EVAL_EMBEDDING_MODEL and run with --ignored --nocapture"]
    fn pooled_semantic_benchmark() {
        let config = BenchmarkConfig::from_env().expect("valid eval configuration");
        let client = LiveEmbedder::new(&config).expect("eval runtime available");
        let report = run_benchmark(FIXTURE, &config, &|role, inputs| client.embed(role, inputs))
            .expect("benchmark should complete");
        let json = serde_json::to_string_pretty(&report).expect("report serializes");
        if let Ok(path) = std::env::var("GR_EVAL_REPORT_PATH") {
            std::fs::write(path, format!("{json}\n")).expect("write eval report");
        }
        println!("{json}");
    }
}
