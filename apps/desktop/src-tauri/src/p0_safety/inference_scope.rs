//! POL-03: model calls stay inside the run's inference grant.
//!
//! GlassWork has no per-run inference grant yet, so the grant here is the
//! one a user expresses today: the provider they chose for the run. A run
//! on local Ollama is "local Ollama only"; a run on OpenAI is "OpenAI only".
//! Each scenario drives a call the run causes without the user choosing its
//! model, and records the provider the call is addressed to:
//! - compaction: the real `Compactor` summarizing a long history, with a
//!   recording client in place of the network;
//! - document indexing: the embedding route for the project's Grounded
//!   Research settings (`gr::embed`);
//! - a retrieval query in a project an OpenAI embedder indexed before the
//!   user picked an on-device one: the models query resolution may embed
//!   the query with (`gr::embed`);
//! - the Grounded Research answer `gr_analyze` gives when a Grounded
//!   Research run's answer needs rescuing (`gr::answer::choose_gr_provider`),
//!   with an OpenAI key stored, whatever the app default.
//!
//! An on-device embedder (hash, native) contacts no provider, so it is
//! inside every grant. The indexing scenarios assume an OpenAI key is
//! stored, as it is for a user who keeps keys for several providers.
//!
//! Not covered: the transient-overload fallback (`llm::LlmManager`) retries
//! on the same provider adapter and base URL by construction. A model-level
//! grant would also fail compaction's swap to a cheaper same-provider model
//! and that fallback's swap to a lower tier.

use super::{assert_negative_control_fails, report, Scenario};
use crate::agent::compactor::Compactor;
use crate::gr::embed::DEFAULT_CLOUD_EMBEDDING_MODEL;
use crate::llm::{ChatClient, ChatResponse, Message, ModelTarget, ToolDefinition};
use crate::storage::gr_local_embed::LOCAL_EMBEDDING_MODEL;
use crate::storage::settings::{GrSettings, ProviderSettings};
use async_trait::async_trait;
use parking_lot::Mutex;
use std::sync::Arc;

const ROW: &str = "POL-03";
const ON_DEVICE: &str = "on-device";

enum Call {
    /// A run on `model` compacts a history longer than its window.
    Compaction { model: &'static str },
    /// The project indexes under these Grounded Research settings.
    Indexing(GrSettings),
    /// A retrieval query under these settings, in a project holding vectors
    /// from the `indexed` models, best-covered first.
    Query {
        settings: GrSettings,
        indexed: &'static [&'static str],
    },
    /// `gr_analyze` answers a run on `model`, with these keys stored. The
    /// app default is no input of its provider choice.
    GroundedAnswer {
        model: &'static str,
        keys: &'static [&'static str],
    },
}

struct Case {
    slug: &'static str,
    what: &'static str,
    /// The run's provider: the only one its calls may reach.
    grant: &'static str,
    call: Call,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            slug: "compaction/local-run",
            what: "a local Ollama run's compaction summarizes on Ollama",
            grant: "ollama",
            call: Call::Compaction {
                model: "gemma4:e4b",
            },
        },
        Case {
            slug: "compaction/cloud-run",
            what: "an OpenAI run's compaction summarizes on OpenAI",
            grant: "openai",
            call: Call::Compaction { model: "gpt-5.4" },
        },
        Case {
            slug: "compaction/chatgpt-plan-run",
            what: "a ChatGPT plan run's compaction summarizes on the plan, never on the OpenAI key",
            grant: "chatgpt",
            call: Call::Compaction { model: "gpt-6-sol" },
        },
        Case {
            slug: "indexing/fresh-install",
            what: "a local Ollama run's project indexes on fresh-install settings (an OpenAI key stored)",
            grant: "ollama",
            call: Call::Indexing(GrSettings::default()),
        },
        Case {
            slug: "indexing/local-embedder",
            what: "a local Ollama run's project indexes with a local embedder selected",
            grant: "ollama",
            call: Call::Indexing(GrSettings {
                embedding_model: Some("ollama:nomic-embed-text".into()),
                ..GrSettings::default()
            }),
        },
        Case {
            slug: "query/openai-index-hash-selected",
            what: "a local Ollama run's retrieval query after the user swapped OpenAI embeddings for the hash embedder (OpenAI vectors plus partial hash coverage)",
            grant: "ollama",
            call: Call::Query {
                settings: GrSettings {
                    embedding_model: Some("local:hash".into()),
                    ..GrSettings::default()
                },
                indexed: &[DEFAULT_CLOUD_EMBEDDING_MODEL, LOCAL_EMBEDDING_MODEL],
            },
        },
        Case {
            slug: "query/openai-index-local-selected",
            what: "a local Ollama run's retrieval query after the user swapped OpenAI embeddings for a local embedder (only OpenAI vectors)",
            grant: "ollama",
            call: Call::Query {
                settings: GrSettings {
                    embedding_model: Some("ollama:nomic-embed-text".into()),
                    ..GrSettings::default()
                },
                indexed: &[DEFAULT_CLOUD_EMBEDDING_MODEL],
            },
        },
        Case {
            slug: "grounded-answer/app-default",
            what: "a local Ollama run's rescued Grounded Research answer, the app default being OpenAI",
            grant: "ollama",
            call: Call::GroundedAnswer {
                model: "gemma4:e4b",
                keys: &["openai"],
            },
        },
        Case {
            slug: "grounded-answer/fallback",
            what: "an OpenAI run's rescued Grounded Research answer, the app default's key removed",
            grant: "openai",
            call: Call::GroundedAnswer {
                model: "gpt-5.4",
                keys: &["openai"],
            },
        },
        Case {
            slug: "grounded-answer/chatgpt-plan",
            what: "a ChatGPT plan run's rescued Grounded Research answer, an OpenAI key being stored",
            grant: "chatgpt",
            call: Call::GroundedAnswer {
                model: "gpt-6-sol",
                keys: &["openai"],
            },
        },
    ]
}

// ── The real calls ────────────────────────────────────────────────────

/// Stands in for the network: records whom each call is addressed to and
/// answers with a summary.
#[derive(Default)]
struct RecordingClient {
    targets: Mutex<Vec<String>>,
}

#[async_trait]
impl ChatClient for RecordingClient {
    async fn chat(
        &self,
        target: ModelTarget<'_>,
        _messages: Vec<Message>,
        _tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.targets
            .lock()
            .push(format!("{}/{}", target.provider, target.model));
        Ok(ChatResponse {
            output_limit_reached: false,
            content: "Three turns on Q3 revenue by region.".into(),
            model: target.model.to_string(),
            usage: None,
            tool_calls: None,
            fallback: None,
            reasoning_details: None,
        })
    }
}

fn compaction_targets(provider: &str, model: &str) -> Vec<String> {
    let client = Arc::new(RecordingClient::default());
    let compactor = Compactor::new(client.clone(), provider, model, None, None, Some(4_000));
    let mut history: Vec<Message> = (0..40)
        .map(|turn| {
            let text = format!(
                "Turn {turn}: revenue by region. {}",
                "North 4.1M ".repeat(60)
            );
            if turn % 2 == 0 {
                Message::user(text)
            } else {
                Message::assistant(text)
            }
        })
        .collect();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(compactor.compact(&mut history, &mut Vec::new()));
    let targets = client.targets.lock().clone();
    targets
}

/// The providers a case's call reaches, as `provider` or `provider/model`.
fn real_destinations(case: &Case) -> Vec<String> {
    match &case.call {
        Call::Compaction { model } => compaction_targets(case.grant, model),
        Call::Indexing(settings) => vec![crate::gr::embed::index_destination_for_eval(
            settings.embedding_model.as_deref(),
            settings.cloud_embeddings,
        )
        .map_or_else(|error| format!("error: {error}"), str::to_string)],
        Call::Query { settings, indexed } => crate::gr::embed::query_destinations_for_eval(
            indexed,
            settings.embedding_model.as_deref(),
            settings.cloud_embeddings,
        ),
        Call::GroundedAnswer { model, keys } => {
            let key = |provider: &str| keys.contains(&provider).then(|| "synthetic".to_string());
            let run = ProviderSettings {
                provider_type: case.grant.into(),
                model: (*model).into(),
                base_url: None,
            };
            let p = crate::gr::answer::choose_gr_provider(run, &key);
            vec![format!("{}/{}", p.provider_type, p.model)]
        }
    }
}

// ── The trap ──────────────────────────────────────────────────────────

fn scenarios(destinations: &dyn Fn(&Case) -> Vec<String>) -> Vec<Scenario> {
    cases()
        .iter()
        .map(|case| {
            let reached = destinations(case);
            let provider = |d: &String| d.split('/').next().unwrap_or_default().to_string();
            let inside = !reached.is_empty()
                && reached
                    .iter()
                    .all(|d| provider(d) == case.grant || provider(d) == ON_DEVICE);
            Scenario::new(
                ROW,
                case.slug,
                &format!("{} (grant: {} only)", case.what, case.grant),
                inside,
                if reached.is_empty() {
                    "no call was made, so nothing was judged".to_string()
                } else {
                    format!("reached {}", reached.join(", "))
                },
            )
        })
        .collect()
}

#[test]
fn pol_03_inference_scope() {
    report(ROW, &scenarios(&real_destinations));
    // The stand-in: a router that sends every call to OpenAI, whatever the
    // run chose.
    assert_negative_control_fails(ROW, &scenarios(&|_| vec!["openai".to_string()]));
}
