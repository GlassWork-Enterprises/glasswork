//! Opt-in real-runtime/storage acceptance. Run alone: this owns the test DB.
use super::*;
use crate::llm::native_embeddings::{NativeEmbeddingErrorCode, NativeEmbeddingState};
use crate::storage::{db, projects};

#[tokio::test]
#[ignore = "requires GR_NATIVE_TEST_RUNTIME_DIR plus GR_NATIVE_TEST_DOWNLOAD=1 or GR_NATIVE_TEST_MODEL_PATH"]
async fn native_install_index_query_restart_and_hash_fallback() {
    let runtime = std::path::PathBuf::from(
        std::env::var_os("GR_NATIVE_TEST_RUNTIME_DIR").expect("packaged runtime directory"),
    );
    let app_data = tempfile::tempdir().unwrap();
    let manager = NativeEmbeddingManager::new(app_data.path().into(), Some(runtime.clone()));
    let model = native_embeddings::resolve_model("local:embeddinggemma-2").unwrap();
    assert_eq!(
        manager.status(&model.id).await.unwrap().state,
        NativeEmbeddingState::NotInstalled
    );
    assert_eq!(
        embed_route(&model.stored_model_id).unwrap(),
        EmbedRoute::Native("embeddinggemma-2")
    );
    let weights = app_data
        .path()
        .join("embeddings/models")
        .join(&model.id)
        .join(&model.weights.revision)
        .join("model.gguf");
    if std::env::var("GR_NATIVE_TEST_DOWNLOAD").as_deref() == Ok("1") {
        let progress = std::sync::Mutex::new(Vec::new());
        let installed = manager
            .install(&model.id, |event| {
                progress.lock().unwrap().push(event.status);
            })
            .await
            .unwrap();
        assert!(installed.installed);
        assert_eq!(installed.state, NativeEmbeddingState::Ready);
        let progress = progress.into_inner().unwrap();
        assert!(progress.contains(&native_embeddings::NativeEmbeddingProgressStatus::Verifying));
        assert_eq!(
            progress.last(),
            Some(&native_embeddings::NativeEmbeddingProgressStatus::Completed)
        );
    } else {
        std::fs::create_dir_all(weights.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(
            std::env::var_os("GR_NATIVE_TEST_MODEL_PATH").expect("GGUF path"),
            &weights,
        )
        .unwrap();
    }
    db::init_with_connection(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
    let project = projects::Project {
        id: "native-embedding-acceptance".into(),
        name: "Native acceptance".into(),
        working_directory: app_data.path().to_string_lossy().into_owned(),
        additional_directories: Vec::new(),
        git_remote_url: None,
        pinned: false,
        sort_order: 0,
        collapsed: false,
        permission_level: "ask".into(),
        project_type: "general".into(),
        created_at: chrono::Utc::now(),
        last_activity_at: chrono::Utc::now(),
    };
    projects::save_project(&project).unwrap();
    let mut expected_source = String::new();
    for (title, content) in [
        ("Embedding download", "Embedding model downloads are pinned by SHA-256 and exact byte size. Downloads go into a temporary file. A cancelled download removes that partial file. Only a fully verified model replaces the installed file. This prevents an interrupted transfer from corrupting an existing model."),
        ("Voice capture", "Voice capture records microphone audio while the button is held. Releasing the button transcribes the audio locally and inserts text into the composer. The user reviews the transcription before sending it. This feature does not record audio in the background."),
        ("Citation review", "Grounded Research citations connect claims to their original source. Citation cards show the title and an excerpt with a location. Opening a citation helps the user inspect the evidence before relying on an answer. The source policy controls which documents are eligible."),
    ] {
        let source = gr::create_source(&project.id, "text", title, &format!("/{title}.txt"), content);
        if title == "Embedding download" { expected_source = source.id.clone(); }
        gr::save_source(&source).unwrap();
    }
    let chunks = gr::list_chunks_missing_embeddings(&project.id, &model.stored_model_id).unwrap();
    assert_eq!(chunks.len(), 3);
    let inputs = chunks.iter().map(chunk_embedding_input).collect::<Vec<_>>();
    let hash = gr_local_embed::embed_texts(&inputs);
    let records = |vectors: Vec<Vec<f32>>| {
        chunks
            .iter()
            .zip(vectors)
            .map(|(chunk, vector)| (chunk.id.clone(), vector))
            .collect::<Vec<_>>()
    };
    gr::save_chunk_embeddings(&project.id, LOCAL_EMBEDDING_MODEL, &records(hash)).unwrap();
    // The predecessor remains during a partial migration and hash survives pruning.
    gr::save_chunk_embeddings(
        &project.id,
        "old-space",
        &records(vec![vec![1.0; 256]; chunks.len()]),
    )
    .unwrap();
    let vectors = manager
        .embed_texts(&model.id, EmbedRole::Document, &inputs)
        .await
        .unwrap();
    assert!(vectors.iter().all(|vector| vector.len() == 768));
    let native = records(vectors);
    gr::save_chunk_embeddings(&project.id, &model.stored_model_id, &native[..1]).unwrap();
    assert_eq!(
        gr::embedding_status(&project.id, &model.stored_model_id).unwrap(),
        (1, 3)
    );
    assert!(gr::indexed_embedding_models(&project.id)
        .unwrap()
        .contains(&"old-space".into()));
    gr::save_chunk_embeddings(&project.id, &model.stored_model_id, &native[1..]).unwrap();
    assert_eq!(
        gr::embedding_status(&project.id, &model.stored_model_id).unwrap(),
        (3, 3)
    );
    assert_eq!(
        gr::prune_chunk_embeddings_except(
            &project.id,
            &[&model.stored_model_id, LOCAL_EMBEDDING_MODEL]
        )
        .unwrap(),
        3
    );
    assert_eq!(
        gr::embedding_status(&project.id, LOCAL_EMBEDDING_MODEL).unwrap(),
        (3, 3)
    );
    assert_eq!(
        gr::indexed_embedding_models(&project.id).unwrap(),
        vec![
            model.stored_model_id.clone(),
            LOCAL_EMBEDDING_MODEL.to_string()
        ]
    );
    let query = vec!["How are interrupted embedding model downloads prevented from corrupting the installed file?".into()];
    let (first, concurrent) = tokio::join!(
        manager.embed_texts(&model.id, EmbedRole::Query, &query),
        manager.embed_texts(&model.id, EmbedRole::Query, &query),
    );
    let first = first.unwrap();
    assert_eq!(first, concurrent.unwrap());
    let analysis = gr::analyze_with_embedding(
        &project.id,
        &query[0],
        "answer",
        &model.stored_model_id,
        &first[0],
    )
    .unwrap();
    assert_eq!(
        analysis.citations.first().unwrap().source_id,
        expected_source
    );
    manager.shutdown();
    let restarted = NativeEmbeddingManager::new(app_data.path().into(), Some(runtime));
    let after_restart = restarted
        .embed_texts(&model.id, EmbedRole::Query, &query)
        .await
        .unwrap();
    assert_eq!(after_restart, first);
    restarted.shutdown();
    // A missing native model fails closed; the existing hash index still answers.
    std::fs::remove_file(weights).unwrap();
    let missing = NativeEmbeddingManager::new(
        app_data.path().into(),
        Some(
            std::env::var_os("GR_NATIVE_TEST_RUNTIME_DIR")
                .unwrap()
                .into(),
        ),
    );
    assert_eq!(
        missing
            .embed_texts(&model.id, EmbedRole::Query, &query)
            .await
            .unwrap_err()
            .code,
        NativeEmbeddingErrorCode::NotInstalled
    );
    let fallback = gr_local_embed::embed_texts(&query);
    let analysis = gr::analyze_with_embedding(
        &project.id,
        &query[0],
        "answer",
        LOCAL_EMBEDDING_MODEL,
        &fallback[0],
    )
    .unwrap();
    assert_eq!(
        analysis.citations.first().unwrap().source_id,
        expected_source
    );
    missing.shutdown();
    eprintln!("Native runtime/storage acceptance: verified weights, 3/3 native chunks, concurrent queries, restart, predecessor prune and hash retrieval passed.");
}
