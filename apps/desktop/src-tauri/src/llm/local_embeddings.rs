//! Real local embeddings over the Ollama `/api/embed` endpoint.
//!
//! This module is the single owner for local-embedding knowledge: which
//! Ollama tags are curated embedders, how the various choice spellings
//! (`ollama:…`, `local:…`, bare tags, legacy planned aliases) resolve to
//! those tags, and how to call the endpoint. Grounded Research routes its
//! local embedding choices through [`resolve_local_embedding_tag`] and
//! [`LocalEmbeddingClient`]; the deterministic hash embedder in
//! `storage::gr_local_embed` stays the offline last resort.
//!
//! The endpoint itself is not this module's to decide: it comes from
//! [`crate::llm::ollama_base_url`], the same resolver the chat adapter and
//! the runtime-status commands use, so a configured `OLLAMA_HOST` cannot
//! send embeddings to one server while install status is read from another.
//!
//! Deliberately UI- and Tauri-free: any crate-internal subsystem (Grounded
//! Research today, agent memory tomorrow) can call it.

use once_cell::sync::Lazy;
use serde::Deserialize;
use serde::Serialize;
use std::fmt;
use std::time::Duration;

/// Cap on a whole embed call. Generous because a cold model load plus a
/// full batch on CPU is genuinely slow.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// Cap on establishing the connection. Retrieval embeds the user's query on
/// the interactive path, so an unreachable host must fail in seconds rather
/// than stall the answer for the whole request budget.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Upper bound on inputs per `/api/embed` call so one huge batch cannot
/// wedge the local server; callers batch above this anyway.
const MAX_INPUTS_PER_REQUEST: usize = 64;
/// Path from this file's directory (`src/llm/`) to the catalog data.
const LOCAL_CATALOG_JSON: &str = include_str!("../../../src/catalog/local-model-catalog.v1.json");
const LOCAL_CATALOG_SCHEMA_VERSION: u32 = 1;

/// A curated local embedding model, as Rust needs it: an identity to match
/// status against and the tag to pull and call. Display metadata
/// (dimensions, download size, input limit, license) stays in
/// `apps/desktop/src/catalog/local-model-catalog.v1.json`, which the
/// TypeScript picker reads directly — copying it through Rust would only
/// give it a second place to drift. All tags were verified pullable from
/// the Ollama library on 2026-09-20.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalEmbeddingModel {
    pub id: &'static str,
    pub ollama_tag: &'static str,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogEmbedderJson {
    id: String,
    ollama_tag: Option<String>,
    stored_model_id: String,
    #[serde(default)]
    runtime: EmbeddingRuntime,
    #[serde(default)]
    aliases: Vec<String>,
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum EmbeddingRuntime {
    #[default]
    Ollama,
    Native,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogJson {
    schema_version: u32,
    embedding_models: Vec<CatalogEmbedderJson>,
}

fn catalog_embedders() -> &'static [CatalogEmbedderJson] {
    static DATA: std::sync::OnceLock<CatalogJson> = std::sync::OnceLock::new();
    let data = DATA.get_or_init(|| {
        let data: CatalogJson = serde_json::from_str(LOCAL_CATALOG_JSON)
            .expect("bundled local model catalog must be valid");
        assert_eq!(
            data.schema_version, LOCAL_CATALOG_SCHEMA_VERSION,
            "unsupported bundled local model catalog schema"
        );
        data
    });
    &data.embedding_models
}

/// The curated local embedding models, in catalog order.
pub fn local_embedding_models() -> &'static [LocalEmbeddingModel] {
    static MODELS: std::sync::OnceLock<Vec<LocalEmbeddingModel>> = std::sync::OnceLock::new();
    MODELS.get_or_init(|| {
        catalog_embedders()
            .iter()
            .filter(|embedder| embedder.runtime == EmbeddingRuntime::Ollama)
            .map(|embedder| LocalEmbeddingModel {
                id: embedder.id.as_str(),
                ollama_tag: embedder
                    .ollama_tag
                    .as_deref()
                    .expect("Ollama model has a tag"),
            })
            .collect()
    })
}

/// Resolve any accepted local-embedding choice spelling to its curated
/// Ollama tag. Accepts `ollama:<tag>`, `local:<id>`, bare tags, and the
/// aliases recorded in the catalog (including the legacy planned alias
/// the UI shipped before the Ollama tag was known). Returns `None` for
/// anything that is not a curated local embedder (cloud models, the hash
/// fallback, …).
pub fn resolve_local_embedding_tag(choice: &str) -> Option<&'static str> {
    resolve_catalog_embedder(choice).and_then(|embedder| embedder.ollama_tag.as_deref())
}

/// Persist catalog-owned identities rather than deriving a vector-space id
/// from a runtime tag. Shipped identities are locked by the fixture below.
pub fn resolve_local_embedding_model_id(choice: &str) -> Option<&'static str> {
    resolve_catalog_embedder(choice).map(|embedder| embedder.stored_model_id.as_str())
}

fn resolve_catalog_embedder(choice: &str) -> Option<&'static CatalogEmbedderJson> {
    let choice = choice.trim();
    if choice.is_empty() {
        return None;
    }
    // `ollama:nomic-embed-text` and bare `nomic-embed-text`.
    let without_prefix = strip_choice_prefix(choice);
    catalog_embedders()
        .iter()
        .filter(|embedder| embedder.runtime == EmbeddingRuntime::Ollama)
        .find(|embedder| {
            embedder.stored_model_id == choice
                || embedder.ollama_tag.as_deref() == Some(without_prefix)
                || embedder.id == without_prefix
                || embedder
                    .aliases
                    .iter()
                    .any(|alias| strip_choice_prefix(alias) == without_prefix)
        })
}

fn strip_choice_prefix(choice: &str) -> &str {
    choice
        .strip_prefix("ollama:")
        .or_else(|| choice.strip_prefix("local:"))
        .unwrap_or(choice)
}

#[derive(Debug)]
pub enum LocalEmbeddingError {
    /// The HTTP stack itself could not be initialized. Separate from
    /// `Unreachable` so "your TLS backend is broken" never reads as
    /// "start Ollama".
    ClientUnavailable(String),
    /// The Ollama server did not answer (not installed / not running).
    Unreachable(String),
    /// The server answered but does not have the embedding model pulled.
    ModelNotInstalled { tag: String },
    /// The server rejected the request.
    Rejected { status: u16, detail: String },
    /// The response shape did not match the request.
    ShapeMismatch(String),
}

impl fmt::Display for LocalEmbeddingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LocalEmbeddingError::ClientUnavailable(detail) => {
                write!(f, "Local embedding client could not start: {detail}")
            }
            LocalEmbeddingError::Unreachable(detail) => {
                write!(f, "Local embedding backend unreachable: {detail}")
            }
            LocalEmbeddingError::ModelNotInstalled { tag } => write!(
                f,
                "Embedding model '{tag}' is not installed. Pull it first: `ollama pull {tag}`."
            ),
            LocalEmbeddingError::Rejected { status, detail } => {
                write!(f, "Local embedding request rejected ({status}): {detail}")
            }
            LocalEmbeddingError::ShapeMismatch(detail) => {
                write!(f, "Local embedding response was malformed: {detail}")
            }
        }
    }
}

impl std::error::Error for LocalEmbeddingError {}

#[derive(Serialize)]
struct EmbedRequest<'a> {
    model: &'a str,
    input: &'a [String],
}

#[derive(Deserialize)]
struct EmbedResponse {
    #[serde(default)]
    embeddings: Vec<Vec<f32>>,
}

/// Client for the Ollama embedding endpoint. Cheap to share; construct once
/// per subsystem (Grounded Research keeps a process-wide instance).
#[derive(Clone)]
pub struct LocalEmbeddingClient {
    client: reqwest::Client,
    base_url: String,
}

impl LocalEmbeddingClient {
    pub fn new() -> Result<Self, LocalEmbeddingError> {
        Self::with_base_url(crate::llm::ollama_base_url())
    }

    pub fn with_base_url(base_url: impl Into<String>) -> Result<Self, LocalEmbeddingError> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .user_agent(concat!("GlassWork-Desktop/", env!("CARGO_PKG_VERSION")))
                .build()
                .map_err(|error| LocalEmbeddingError::ClientUnavailable(error.to_string()))?,
            base_url: base_url.into().trim_end_matches('/').to_string(),
        })
    }

    /// Embed `inputs` with the curated `ollama_tag` (see
    /// [`resolve_local_embedding_tag`]). Returns one vector per input, in
    /// order. Large batches are chunked so a single call cannot wedge the
    /// local server.
    pub async fn embed_texts(
        &self,
        ollama_tag: &str,
        inputs: &[String],
    ) -> Result<Vec<Vec<f32>>, LocalEmbeddingError> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let mut vectors = Vec::with_capacity(inputs.len());
        for chunk in inputs.chunks(MAX_INPUTS_PER_REQUEST) {
            vectors.extend(self.embed_chunk(ollama_tag, chunk).await?);
        }
        // A server/model change between batches must not create a mixed-width
        // index that coverage later mistakes for a complete one.
        validate_embed_response(&vectors, inputs.len())?;
        Ok(vectors)
    }

    async fn embed_chunk(
        &self,
        ollama_tag: &str,
        inputs: &[String],
    ) -> Result<Vec<Vec<f32>>, LocalEmbeddingError> {
        let response = self
            .client
            .post(format!("{}/api/embed", self.base_url))
            .json(&EmbedRequest {
                model: ollama_tag,
                input: inputs,
            })
            .send()
            .await
            .map_err(|error| LocalEmbeddingError::Unreachable(error.to_string()))?;

        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            // Ollama answers 404 with `{"error":"model 'x' not found"}` when
            // the tag is not pulled.
            return Err(LocalEmbeddingError::ModelNotInstalled {
                tag: ollama_tag.to_string(),
            });
        }
        if !status.is_success() {
            let detail = response.text().await.unwrap_or_default();
            let detail = detail.trim();
            return Err(LocalEmbeddingError::Rejected {
                status: status.as_u16(),
                detail: if detail.is_empty() {
                    "no detail".to_string()
                } else {
                    truncate(detail, 300)
                },
            });
        }
        let parsed: EmbedResponse = response
            .json()
            .await
            .map_err(|error| LocalEmbeddingError::ShapeMismatch(error.to_string()))?;
        parse_embed_response(&parsed.embeddings, inputs.len())
    }
}

/// Shared process-wide client for Grounded Research's background
/// embedding refresh. Building one reqwest client per batch would throw
/// away connection pooling on every refresh pass.
pub fn shared_client() -> Result<&'static LocalEmbeddingClient, LocalEmbeddingError> {
    static CLIENT: Lazy<Result<LocalEmbeddingClient, String>> =
        Lazy::new(|| LocalEmbeddingClient::new().map_err(|error| error.to_string()));
    CLIENT
        .as_ref()
        .map_err(|error| LocalEmbeddingError::ClientUnavailable(error.clone()))
}

fn parse_embed_response(
    embeddings: &[Vec<f32>],
    expected_inputs: usize,
) -> Result<Vec<Vec<f32>>, LocalEmbeddingError> {
    validate_embed_response(embeddings, expected_inputs)?;
    Ok(embeddings.to_vec())
}

fn validate_embed_response(
    embeddings: &[Vec<f32>],
    expected_inputs: usize,
) -> Result<(), LocalEmbeddingError> {
    if embeddings.len() != expected_inputs {
        return Err(LocalEmbeddingError::ShapeMismatch(format!(
            "expected {expected_inputs} vectors, got {}",
            embeddings.len()
        )));
    }
    let width = embeddings.first().map_or(0, Vec::len);
    if embeddings.iter().any(|vector| {
        vector.is_empty()
            || vector.len() != width
            || vector.iter().any(|value| !value.is_finite())
            || vector.iter().all(|value| *value == 0.0)
    }) {
        return Err(LocalEmbeddingError::ShapeMismatch(
            "vectors must have one nonzero width and contain finite, nonzero embeddings"
                .to_string(),
        ));
    }
    Ok(())
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A one-shot loopback HTTP server. Hermetic: binds port 0, answers a
    /// single request, and never touches a real Ollama. Drains the whole
    /// request before replying so the client is never reset mid-write.
    async fn stub_server(status_line: &'static str, body: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("stub server should bind a loopback port");
        let address = listener
            .local_addr()
            .expect("stub server should report its port");
        tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            drain_request(&mut stream).await;
            let response = format!(
                "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.flush().await;
        });
        format!("http://{address}")
    }

    async fn drain_request(stream: &mut tokio::net::TcpStream) {
        let mut request = Vec::new();
        let mut buffer = [0u8; 1024];
        loop {
            let Ok(read) = stream.read(&mut buffer).await else {
                return;
            };
            if read == 0 {
                return;
            }
            request.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&request);
            let Some(header_end) = text.find("\r\n\r\n") else {
                continue;
            };
            let declared = text[..header_end]
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    if name.eq_ignore_ascii_case("content-length") {
                        value.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + declared {
                return;
            }
        }
    }

    #[test]
    fn resolves_every_accepted_spelling() {
        assert_eq!(
            resolve_local_embedding_tag("ollama:nomic-embed-text"),
            Some("nomic-embed-text")
        );
        assert_eq!(
            resolve_local_embedding_tag("local:nomic-embed-text"),
            Some("nomic-embed-text")
        );
        assert_eq!(
            resolve_local_embedding_tag("nomic-embed-text"),
            Some("nomic-embed-text")
        );
        assert_eq!(
            resolve_local_embedding_tag("ollama:embeddinggemma:300m"),
            Some("embeddinggemma:300m")
        );
        // The legacy planned alias the picker shipped before the Ollama
        // tag was verified upgrades to the real tag.
        assert_eq!(
            resolve_local_embedding_tag("local:embeddinggemma-300m-qat-q4"),
            Some("embeddinggemma:300m")
        );
        assert_eq!(
            resolve_local_embedding_tag("ollama:qwen3-embedding:0.6b"),
            Some("qwen3-embedding:0.6b")
        );
    }

    #[test]
    fn rejects_non_embedder_choices() {
        assert_eq!(resolve_local_embedding_tag(""), None);
        assert_eq!(resolve_local_embedding_tag("   "), None);
        // Cloud models and the hash fallback must not route here.
        assert_eq!(resolve_local_embedding_tag("text-embedding-3-small"), None);
        assert_eq!(
            resolve_local_embedding_tag("glasswork-local-lexical-v1"),
            None
        );
        assert_eq!(resolve_local_embedding_tag("local:hash"), None);
        assert_eq!(resolve_local_embedding_tag("qwen3:32b"), None);
        // Retired picker options must keep falling through to the hash
        // fallback rather than matching a curated embedder by accident.
        assert_eq!(resolve_local_embedding_tag("local:qwen-small"), None);
        assert_eq!(resolve_local_embedding_tag("local:mistral-small"), None);
    }

    #[test]
    fn curated_models_have_unique_ids_and_tags() {
        let models = local_embedding_models();
        let mut ids = std::collections::HashSet::new();
        let mut tags = std::collections::HashSet::new();
        for model in models {
            assert!(ids.insert(model.id), "duplicate embedder id");
            assert!(tags.insert(model.ollama_tag), "duplicate embedder tag");
        }
        assert_eq!(models.len(), 3);
    }

    // SHIPPED SPACE LOCK: app-owned parameters cannot change under an id
    // already present in users' SQLite indexes. null weightsSha256 records
    // a real legacy limitation: Ollama owns those mutable tag contents.
    fn check_shipped_spaces(catalog: &serde_json::Value) -> Result<(), String> {
        let shipped: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../fixtures/gr_shipped_embedding_spaces.json"
        ))
        .expect("shipped embedding spaces parse");
        let entries = catalog["embeddingModels"].as_array().unwrap();
        let mut ids = std::collections::HashSet::new();
        for entry in entries {
            let id = entry["storedModelId"].as_str().ok_or("missing stored id")?;
            let runtime = entry["runtime"].as_str().unwrap_or("ollama");
            if !matches!(runtime, "ollama" | "native")
                || !id.starts_with(&format!("{runtime}:"))
                || id.len() <= runtime.len() + 1
            {
                return Err(format!("stored id must name its local runtime: {id}"));
            }
            if !ids.insert(id) {
                return Err(format!("duplicate stored id: {id}"));
            }
        }
        for locked in shipped {
            let entry = entries
                .iter()
                .find(|entry| entry["storedModelId"] == locked["storedModelId"])
                .ok_or_else(|| format!("shipped space removed: {}", locked["storedModelId"]))?;
            let effective = serde_json::json!({
                "storedModelId": entry["storedModelId"],
                "runtime": entry.get("runtime").cloned().unwrap_or(serde_json::json!("ollama")),
                "ollamaTag": entry["ollamaTag"],
                "weightsSha256": entry["weights"]["sha256"],
                "dimensions": entry["dimensions"],
                "storedDimensions": entry.get("storedDimensions").unwrap_or(&entry["dimensions"]),
                "queryPrefix": entry.get("queryPrefix").cloned().unwrap_or(serde_json::json!("")),
                "documentPrefix": entry.get("documentPrefix").cloned().unwrap_or(serde_json::json!("")),
                "runtimeContract": entry["runtimeContract"],
                "inputFormatVersion": entry.get("inputFormatVersion").cloned().unwrap_or(serde_json::json!("gr-title-location-v1")),
            });
            if effective != locked {
                return Err(format!(
                    "shipped space changed: {}",
                    locked["storedModelId"]
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn shipped_embedding_spaces_remain_compatible() {
        let catalog = serde_json::from_str(LOCAL_CATALOG_JSON).unwrap();
        check_shipped_spaces(&catalog).unwrap();
        for embedder in catalog_embedders()
            .iter()
            .filter(|embedder| embedder.runtime == EmbeddingRuntime::Ollama)
        {
            assert_eq!(
                resolve_local_embedding_model_id(&embedder.id),
                Some(embedder.stored_model_id.as_str())
            );
            assert_eq!(
                resolve_local_embedding_tag(&embedder.stored_model_id),
                embedder.ollama_tag.as_deref()
            );
        }
    }

    #[test]
    fn shipped_space_lock_rejects_mutation_removal_and_duplicate_ids() {
        let original: serde_json::Value = serde_json::from_str(LOCAL_CATALOG_JSON).unwrap();
        for (field, value) in [
            ("storedModelId", serde_json::json!("ollama:new-id")),
            ("runtime", serde_json::json!("native")),
            ("ollamaTag", serde_json::json!("different-tag")),
            ("dimensions", serde_json::json!(256)),
            ("storedDimensions", serde_json::json!(256)),
            ("queryPrefix", serde_json::json!("search_query: ")),
            ("documentPrefix", serde_json::json!("search_document: ")),
            ("runtimeContract", serde_json::json!("different-runtime")),
            ("inputFormatVersion", serde_json::json!("content-only-v2")),
            ("weights", serde_json::json!({"sha256": "changed"})),
        ] {
            let mut changed = original.clone();
            changed["embeddingModels"][0][field] = value;
            assert!(check_shipped_spaces(&changed).is_err(), "{field}");
        }
        let mut removed = original.clone();
        removed["embeddingModels"].as_array_mut().unwrap().remove(0);
        assert!(check_shipped_spaces(&removed).is_err());
        let mut added = original.clone();
        let mut new_entry = original["embeddingModels"][0].clone();
        new_entry["storedModelId"] = serde_json::json!("ollama:new-space");
        added["embeddingModels"]
            .as_array_mut()
            .unwrap()
            .push(new_entry.clone());
        assert!(check_shipped_spaces(&added).is_ok());
        added["embeddingModels"]
            .as_array_mut()
            .unwrap()
            .push(new_entry);
        assert!(check_shipped_spaces(&added).is_err());
    }

    #[test]
    fn embed_request_serializes_model_and_input_array() {
        let inputs = vec!["hello".to_string(), "world".to_string()];
        let json = serde_json::to_value(&EmbedRequest {
            model: "nomic-embed-text",
            input: &inputs,
        })
        .expect("request should serialize");
        assert_eq!(json["model"], "nomic-embed-text");
        assert_eq!(json["input"], serde_json::json!(["hello", "world"]));
    }

    #[test]
    fn embed_response_parses_vectors_in_order() {
        let parsed: EmbedResponse = serde_json::from_value(serde_json::json!({
            "embeddings": [[0.1, 0.2], [0.3, 0.4]]
        }))
        .expect("response should deserialize");
        let vectors = parse_embed_response(&parsed.embeddings, 2).expect("parses");
        assert_eq!(vectors, vec![vec![0.1, 0.2], vec![0.3, 0.4]]);
    }

    #[test]
    fn embed_response_rejects_count_mismatch_and_empty_vectors() {
        let parsed: EmbedResponse = serde_json::from_value(serde_json::json!({
            "embeddings": [[0.1]]
        }))
        .expect("response should deserialize");
        assert!(parse_embed_response(&parsed.embeddings, 2).is_err());
        let empty: EmbedResponse = serde_json::from_value(serde_json::json!({
            "embeddings": [[]]
        }))
        .expect("response should deserialize");
        assert!(matches!(
            parse_embed_response(&empty.embeddings, 1),
            Err(LocalEmbeddingError::ShapeMismatch(_))
        ));
    }

    #[test]
    fn embed_response_rejects_mixed_width_nonfinite_and_zero_vectors() {
        for vectors in [
            vec![vec![1.0], vec![1.0, 2.0]],
            vec![vec![f32::NAN]],
            vec![vec![f32::INFINITY]],
            vec![vec![0.0, 0.0]],
        ] {
            assert!(matches!(
                parse_embed_response(&vectors, vectors.len()),
                Err(LocalEmbeddingError::ShapeMismatch(_))
            ));
        }
    }

    #[tokio::test]
    async fn empty_input_short_circuits_without_network() {
        // Would fail the test if it touched the network: no server here.
        let client =
            LocalEmbeddingClient::with_base_url("http://127.0.0.1:1").expect("client builds");
        let vectors = client
            .embed_texts("nomic-embed-text", &[])
            .await
            .expect("empty input ok");
        assert!(vectors.is_empty());
    }

    #[tokio::test]
    async fn successful_response_returns_vectors_in_request_order() {
        let base_url = stub_server("200 OK", r#"{"embeddings":[[0.1,0.2],[0.3,0.4]]}"#).await;
        let client = LocalEmbeddingClient::with_base_url(base_url).expect("client builds");
        let vectors = client
            .embed_texts(
                "nomic-embed-text",
                &["first".to_string(), "second".to_string()],
            )
            .await
            .expect("stub answers");
        assert_eq!(vectors, vec![vec![0.1, 0.2], vec![0.3, 0.4]]);
    }

    #[tokio::test]
    async fn inconsistent_width_between_http_batches_is_rejected() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for embeddings in [vec![vec![1.0, 2.0]; 64], vec![vec![1.0]]] {
                let (mut stream, _) = listener.accept().await.unwrap();
                drain_request(&mut stream).await;
                let body = serde_json::json!({"embeddings": embeddings}).to_string();
                stream.write_all(format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                ).as_bytes()).await.unwrap();
            }
        });
        let client = LocalEmbeddingClient::with_base_url(base_url).unwrap();
        let error = client
            .embed_texts("test-model", &vec!["input".to_string(); 65])
            .await
            .unwrap_err();
        assert!(matches!(error, LocalEmbeddingError::ShapeMismatch(_)));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn not_found_names_the_missing_tag_rather_than_a_bare_404() {
        // The failure a user who never pulled the embedder actually hits.
        let base_url = stub_server("404 Not Found", r#"{"error":"model not found"}"#).await;
        let client = LocalEmbeddingClient::with_base_url(base_url).expect("client builds");
        let error = client
            .embed_texts("nomic-embed-text", &["hello".to_string()])
            .await
            .expect_err("404 should be an error");
        assert!(matches!(
            &error,
            LocalEmbeddingError::ModelNotInstalled { tag } if tag.as_str() == "nomic-embed-text"
        ));
        assert!(error.to_string().contains("ollama pull nomic-embed-text"));
    }

    #[tokio::test]
    async fn server_errors_surface_status_and_detail() {
        let base_url = stub_server("500 Internal Server Error", r#"{"error":"boom"}"#).await;
        let client = LocalEmbeddingClient::with_base_url(base_url).expect("client builds");
        let error = client
            .embed_texts("nomic-embed-text", &["hello".to_string()])
            .await
            .expect_err("500 should be an error");
        let LocalEmbeddingError::Rejected { status, detail } = &error else {
            panic!("expected a rejection, got {error:?}");
        };
        assert_eq!(*status, 500);
        assert!(detail.contains("boom"));
    }

    #[tokio::test]
    async fn short_response_is_a_shape_mismatch_not_a_silent_truncation() {
        // One vector for two inputs would otherwise mis-pair every chunk
        // with its neighbour's embedding.
        let base_url = stub_server("200 OK", r#"{"embeddings":[[0.1,0.2]]}"#).await;
        let client = LocalEmbeddingClient::with_base_url(base_url).expect("client builds");
        let error = client
            .embed_texts(
                "nomic-embed-text",
                &["first".to_string(), "second".to_string()],
            )
            .await
            .expect_err("count mismatch should be an error");
        assert!(matches!(error, LocalEmbeddingError::ShapeMismatch(_)));
    }

    #[tokio::test]
    async fn unreachable_server_is_reported_as_unreachable() {
        // Port 1 on loopback refuses immediately: no timeout, no flake.
        let client =
            LocalEmbeddingClient::with_base_url("http://127.0.0.1:1").expect("client builds");
        let error = client
            .embed_texts("nomic-embed-text", &["hello".to_string()])
            .await
            .expect_err("refused connection should be an error");
        assert!(matches!(error, LocalEmbeddingError::Unreachable(_)));
    }
}
