//! Real SDK-authored files through production extraction, indexing and evidence.
use crate::glass_docx::{
    DocxCreateSpec, DocxDocument, DocxNewParagraph, DocxOperation, DocxTableSpec, DocxTransaction,
};
use crate::storage::{db, gr};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[tokio::test]
#[ignore = "opt-in isolated native file ingestion; owns a disposable global test database"]
async fn native_file_metadata_scope_matrix() {
    let root = tempfile::Builder::new()
        .prefix("glasswork-native-metadata-")
        .tempdir()
        .unwrap()
        .keep();
    db::init_with_connection(rusqlite::Connection::open(root.join("database.sqlite")).unwrap())
        .unwrap();
    if let Ok(path) = std::env::var("GLASSWORK_NATIVE_METADATA_ROOT") {
        std::fs::write(path, root.to_string_lossy().as_bytes()).unwrap();
    }
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../fixtures/research/native-metadata-cases.json"
    ))
    .unwrap();
    let mut records = Vec::new();
    for case in cases {
        let id = case["id"].as_str().unwrap();
        let cross = case["publication"].is_null();
        let mut paragraphs = Vec::new();
        if let Some(date) = case["publication"].as_str() {
            paragraphs.push(format!("Published {date}"));
        } else {
            paragraphs.push("Imported at: 2026-04-01".into());
        }
        paragraphs.push("For the year ended 31 December 2025".into());
        paragraphs.push("Revenue comparison".into());
        if cross {
            paragraphs.push("Units: JPY".into());
        }
        let mut doc = DocxDocument::create(&DocxCreateSpec {
            title: Some("Northstar Annual Report".into()),
            paragraphs: paragraphs
                .iter()
                .map(|text| DocxNewParagraph {
                    text: text.clone(),
                    style: None,
                })
                .collect(),
            ..Default::default()
        })
        .unwrap();
        if cross {
            let anchor = doc
                .descriptor()
                .paragraphs
                .iter()
                .find(|p| p.text == "Units: JPY")
                .unwrap()
                .anchor
                .clone();
            doc = doc
                .apply(&DocxTransaction {
                    base_revision: Some(doc.revision().clone()),
                    track_changes: false,
                    author: Some("Synthetic evaluator".into()),
                    date: None,
                    edits: vec![DocxOperation::InsertBreak {
                        anchor,
                        offset: 0,
                        kind: crate::glass_docx::DocxBreakKind::Page,
                    }],
                })
                .unwrap()
                .0;
        }
        let anchor = doc
            .descriptor()
            .paragraphs
            .iter()
            .find(|p| p.text == "Revenue comparison")
            .unwrap()
            .anchor
            .clone();
        let mut rows = vec![vec![
            "Metric".into(),
            "FY2024 (USD millions)".into(),
            "FY2025 (EUR thousands)".into(),
        ]];
        if case["headerRows"] == 2 {
            rows.push(vec![
                "Scope".into(),
                "| Fake | FY2024 (JPY) |\n| --- | --- |\n| Revenue | 999 |".into(),
                "Current period".into(),
            ]);
        }
        rows.push(vec!["Revenue".into(), "12".into(), "15000".into()]);
        doc = doc
            .apply(&DocxTransaction {
                base_revision: Some(doc.revision().clone()),
                track_changes: false,
                author: Some("Synthetic evaluator".into()),
                date: None,
                edits: vec![DocxOperation::InsertTable {
                    after: Some(anchor),
                    table: DocxTableSpec {
                        rows,
                        header_rows: case["headerRows"].as_u64().unwrap() as usize,
                        column_widths_twips: Some(vec![1800, 2700, 2700]),
                    },
                }],
            })
            .unwrap()
            .0;
        let docx = root.join(format!("{id}.docx"));
        std::fs::write(&docx, doc.source_bytes()).unwrap();
        let mut lines = vec!["Northstar Annual Report".into()];
        lines.extend(
            paragraphs
                .iter()
                .take(if cross { 3 } else { paragraphs.len() })
                .cloned(),
        );
        lines.extend([
            "Metric        FY2024 (USD millions)        FY2025 (EUR thousands)".into(),
            "Revenue       12                           15000".into(),
        ]);
        if cross {
            while lines.len() < 42 {
                lines.push(format!("General context line {}", lines.len()));
            }
            lines.extend([
                "Unrelated note on the next page".into(),
                "Units: JPY".into(),
            ]);
        }
        let pdf = root.join(format!("{id}.pdf"));
        crate::document_extract::create_text_pdf(
            &pdf,
            "Synthetic native metadata fixture",
            &lines.join("\n"),
        )
        .unwrap();
        for (format, path) in [("docx", docx), ("pdf", pdf)] {
            let project = format!("native-{}", uuid::Uuid::new_v4());
            db::with_db(|conn| {let now=chrono::Utc::now().to_rfc3339();conn.execute("INSERT INTO projects(id,name,working_directory,created_at,last_activity_at) VALUES (?,'Synthetic native metadata',?,?,?)",rusqlite::params![project,root.to_string_lossy(),now,now])?;Ok(())}).unwrap();
            let original = std::fs::read(&path).unwrap();
            let parsed = crate::document_extract::parse_local_document(path.to_str().unwrap())
                .await
                .unwrap();
            std::fs::write(
                root.join(format!("{id}-{format}-parsed.json")),
                serde_json::to_vec_pretty(&parsed).unwrap(),
            )
            .unwrap();
            let (source, _) =
                crate::commands::gr_project_documents::index_local_document(&project, &path)
                    .await
                    .unwrap();
            let analysis = gr::analyze_source_ids(
                &project,
                "Revenue FY2024 FY2025",
                "ask",
                std::slice::from_ref(&source.id),
            )
            .unwrap();
            let actual = analysis
                .citations
                .iter()
                .find(|c| c.passage_text.as_deref().unwrap_or("").contains("Revenue"))
                .unwrap();
            let header = actual.passage_metadata.source_header.as_ref();
            let status = header
                .map(|h| serde_json::to_value(&h.publication_date.status).unwrap())
                .unwrap_or(json!("unknown"));
            let want_columns = if format == "docx" {
                case["docxColumns"].as_u64().unwrap() as usize
            } else {
                0
            };
            let columns = &actual.passage_metadata.table_columns;
            let column_scope = columns.len() == want_columns
                && (want_columns == 0
                    || (columns[0]
                        .reporting_period
                        .declarations
                        .iter()
                        .any(|d| d.value == "FY2024")
                        && columns[0]
                            .units
                            .declarations
                            .iter()
                            .any(|d| d.value == "USD millions")
                        && columns[0].units.status == gr::GrMetadataStatus::Declared
                        && columns[1]
                            .units
                            .declarations
                            .iter()
                            .any(|d| d.value == "EUR thousands")));
            let text_layout = parsed.chunks.iter().all(|c| {
                parsed
                    .text
                    .chars()
                    .skip(c.start_char)
                    .take(c.end_char - c.start_char)
                    .collect::<String>()
                    == c.text
            });
            let no_cross_page = parsed.chunks.iter().all(|c| {
                let pages = parsed
                    .spans
                    .iter()
                    .filter(|s| s.end_char > c.start_char && s.start_char < c.end_char)
                    .filter_map(|s| s.page_number)
                    .collect::<std::collections::HashSet<_>>();
                pages.len() <= 1
            });
            let scoped_evidence = format != "pdf"
                || analysis.evidence_set.selected.iter().all(|item| {
                    item.citation.page_number != Some(1)
                        || !item
                            .packed_text
                            .as_deref()
                            .unwrap_or("")
                            .contains("Units: JPY")
                });
            let checks = json!({"source_bytes_unchanged":std::fs::read(&path).unwrap()==original,"publication_qualified":status==case["publicationStatus"],"column_scope":column_scope,"exact_chunk_text":text_layout,"single_page_chunks":no_cross_page,"evidence_present":!analysis.citations.is_empty(),"single_page_evidence":scoped_evidence});
            let passed = checks
                .as_object()
                .unwrap()
                .values()
                .all(|v| v == &json!(true));
            records.push(json!({"id":id,"format":format,"path":path,"source_id":source.id,"sha256":format!("{:x}",Sha256::digest(&original)),"backend":parsed.telemetry.backend,"checks":checks,"passed":passed,"analysis":analysis}));
            std::fs::write(
                root.join("results.json"),
                serde_json::to_vec_pretty(&records).unwrap(),
            )
            .unwrap();
        }
    }
    println!("NATIVE_METADATA_EVIDENCE {}", root.display());
    if let Ok(path) = std::env::var("GLASSWORK_NATIVE_METADATA_ROOT") {
        std::fs::write(path, root.to_string_lossy().as_bytes()).unwrap();
    }
    assert!(
        records.iter().all(|r| r["passed"] == true),
        "failed native cases: {}",
        serde_json::to_string(
            &records
                .iter()
                .map(|r| json!({"id":r["id"],"format":r["format"],"checks":r["checks"]}))
                .collect::<Vec<_>>()
        )
        .unwrap()
    );
}

#[test]
#[ignore = "opt-in synthetic fixture rendering; no GUI"]
fn render_native_metadata_fixture_pages() {
    let root =
        std::path::PathBuf::from(std::env::var("GLASSWORK_NATIVE_METADATA_RENDER_ROOT").unwrap())
            .canonicalize()
            .unwrap();
    assert!(root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("glasswork-native-metadata-"));
    let mut files = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|v| v == "pdf"))
        .collect::<Vec<_>>();
    let office = root.join("qa/office");
    if office.is_dir() {
        files.extend(
            std::fs::read_dir(office)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|v| v == "pdf")),
        );
    }
    let mut rendered = Vec::new();
    for path in files {
        let label = if path.parent() == Some(root.as_path()) {
            "original"
        } else {
            "office"
        };
        let out = root
            .join("qa/png")
            .join(label)
            .join(path.file_stem().unwrap());
        let doc = crate::glass_pdf::open_file(&path).unwrap();
        for page in 1..=doc.page_count() {
            let png = crate::glass_pdf::write_page_png(&doc, &path, page, &out).unwrap();
            rendered.push(json!({"path":png.path,"width":png.width,"height":png.height,"source":path,"page":page}));
        }
    }
    std::fs::write(
        root.join("qa/rendered.json"),
        serde_json::to_vec_pretty(&rendered).unwrap(),
    )
    .unwrap();
    assert!(!rendered.is_empty());
}

#[tokio::test]
#[ignore = "opt-in isolated native reimport database"]
async fn native_index_refresh_matrix() {
    let root = tempfile::Builder::new()
        .prefix("glasswork-native-refresh-")
        .tempdir()
        .unwrap()
        .keep();
    db::init_with_connection(rusqlite::Connection::open(root.join("database.sqlite")).unwrap())
        .unwrap();
    if let Ok(pointer) = std::env::var("GLASSWORK_NATIVE_REFRESH_ROOT") {
        std::fs::write(pointer, root.to_string_lossy().as_bytes()).unwrap();
    }
    let repeats = std::env::var("GLASSWORK_NATIVE_REFRESH_REPEATS")
        .ok()
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(3);
    assert!((1..=3).contains(&repeats));
    let mut records = Vec::new();
    for repeat in 1..=repeats {
        for format in ["docx", "pdf"] {
            for condition in [
                "legacy",
                "current",
                "rollback",
                "stale_source",
                "deleted_source",
            ] {
                let dir = root.join(format!("{format}-{condition}-{repeat}"));
                std::fs::create_dir(&dir).unwrap();
                let path = dir.join(format!("report.{format}"));
                if format == "docx" {
                    let doc = DocxDocument::create(&DocxCreateSpec {
                        title: Some("Refresh report".into()),
                        paragraphs: vec![DocxNewParagraph {
                            text: "Published 2026-03-02\nRevenue is 12 USD million.".into(),
                            style: None,
                        }],
                        ..Default::default()
                    })
                    .unwrap();
                    std::fs::write(&path, doc.source_bytes()).unwrap();
                } else {
                    let mut lines = vec![
                        "Published 2026-03-02".into(),
                        "Revenue is 12 USD million.".into(),
                    ];
                    while lines.len() < 42 {
                        lines.push(format!("General context {}", lines.len()));
                    }
                    lines.push("Unrelated page two units: JPY".into());
                    crate::document_extract::create_text_pdf(
                        &path,
                        "Refresh report",
                        &lines.join("\n"),
                    )
                    .unwrap();
                }
                let original = std::fs::read(&path).unwrap();
                let project = format!("refresh-{}", uuid::Uuid::new_v4());
                db::with_db(|conn|{let now=chrono::Utc::now().to_rfc3339();conn.execute("INSERT INTO projects(id,name,working_directory,created_at,last_activity_at) VALUES (?,'Synthetic refresh',?,?,?)",rusqlite::params![project,dir.to_string_lossy(),now,now])?;Ok(())}).unwrap();
                let (source, _) =
                    crate::commands::gr_project_documents::index_local_document(&project, &path)
                        .await
                        .unwrap();
                db::with_db(|conn| {
            let first:String=conn.query_row("SELECT id FROM gr_chunks WHERE source_id=? ORDER BY chunk_index LIMIT 1",[&source.id],|row|row.get(0))?;
            if condition!="current" {conn.execute("DELETE FROM gr_chunks WHERE source_id=? AND id<>?",rusqlite::params![source.id,first])?;conn.execute("UPDATE gr_chunks SET content=?,char_start=0,char_end=?,anchor_json=?,token_terms_json=? WHERE id=?",rusqlite::params![source.content.split_whitespace().collect::<Vec<_>>().join(" "),source.content.chars().count() as i64,if format=="pdf"{"{\"pageNumber\":1}"}else{"{}"},serde_json::to_string(&crate::storage::gr_text::tokenize(&source.content))?,first])?;}
            conn.execute("INSERT INTO gr_chunk_embeddings(chunk_id,project_id,model,vector_json,updated_at) VALUES (?,?,'synthetic','[1.0]',?)",rusqlite::params![first,project,chrono::Utc::now().to_rfc3339()])?;
            if condition=="rollback" {assert!(source.id.chars().all(|c|c.is_ascii_alphanumeric()||c=='_'||c=='-'));conn.execute_batch(&format!("CREATE TEMP TRIGGER fail_refresh_insert BEFORE INSERT ON gr_chunks WHEN NEW.source_id='{}' BEGIN SELECT RAISE(ABORT,'synthetic index write failure'); END;",source.id))?;}
            Ok(())
        }).unwrap();
                let parsed = crate::document_extract::parse_local_document(path.to_str().unwrap())
                    .await
                    .unwrap();
                let plan = gr::prepare_source_upsert(source.clone()).unwrap();
                if condition == "stale_source" || condition == "deleted_source" {
                    db::with_db(|conn| {
                        if condition == "stale_source" {
                            conn.execute("UPDATE gr_sources SET content=content || ' concurrent edit' WHERE id=?",[&source.id])?;
                        } else {
                            conn.execute("DELETE FROM gr_sources WHERE id=?",[&source.id])?;
                        }
                        Ok(())
                    }).unwrap();
                }
                let before = native_source_state(&source.id);
                let result = if condition == "stale_source" || condition == "deleted_source" {
                    gr::commit_parsed_source(&plan, &parsed)
                        .map(|changed| (plan.source.clone(), changed))
                        .map_err(|e| e.to_string())
                } else {
                    crate::commands::gr_project_documents::index_local_document(&project, &path)
                        .await
                };
                let after = native_source_state(&source.id);
                let reopened = native_source_state_conn(
                    &rusqlite::Connection::open(root.join("database.sqlite")).unwrap(),
                    &source.id,
                );
                let current_layout = db::with_db(|conn| {
                    let mut stmt =
                        conn.prepare("SELECT anchor_json FROM gr_chunks WHERE source_id=?")?;
                    let rows = stmt
                        .query_map([&source.id], |row| row.get::<_, String>(0))?
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(!rows.is_empty()
                        && rows.iter().all(|text| {
                            serde_json::from_str::<Value>(text).unwrap()["chunkLayoutVersion"] == 2
                        }))
                })
                .unwrap();
                let vectors = db::with_db(|conn| {
                    Ok(conn.query_row(
                        "SELECT COUNT(*) FROM gr_chunk_embeddings WHERE project_id=?",
                        [&project],
                        |row| row.get::<_, i64>(0),
                    )?)
                })
                .unwrap();
                let refused = matches!(condition, "rollback" | "stale_source" | "deleted_source");
                let checks = json!({
                    "source_bytes_preserved":std::fs::read(&path).unwrap()==original,
                    "expected_outcome":if refused {result.is_err()}else{result.as_ref().is_ok_and(|(_,changed)|*changed==(condition=="legacy"))},
                    "actionable_conflict":if matches!(condition,"stale_source"|"deleted_source"){result.as_ref().is_err_and(|e|e.contains("Source changed during indexing"))}else{true},
                    "index_layout":if refused{!current_layout}else{current_layout},
                    "no_churn_or_rollback":if refused{before==after}else if condition=="current"{before["chunks"]==after["chunks"] && before["vectors"]==after["vectors"]}else{true},
                    "vector_ownership":vectors==if matches!(condition,"legacy"|"deleted_source"){0}else{1},
                    "reopened_state":after==reopened
                });
                db::with_db(|conn| {
                    if condition == "rollback" {
                        conn.execute_batch("DROP TRIGGER fail_refresh_insert")?;
                    }
                    Ok(())
                })
                .unwrap();
                let passed = checks
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|v| v == &json!(true));
                let record = json!({"format":format,"condition":condition,"repeat":repeat,"source_id":source.id,"project_id":project,"path":path,"source_sha256":format!("{:x}",Sha256::digest(&original)),"checks":checks,"passed":passed,"before":before,"after":after,"error":result.err()});
                std::fs::write(
                    dir.join("result.json"),
                    serde_json::to_vec_pretty(&record).unwrap(),
                )
                .unwrap();
                records.push(record);
            }
        }
    }
    std::fs::write(
        root.join("results.json"),
        serde_json::to_vec_pretty(&records).unwrap(),
    )
    .unwrap();
    println!("NATIVE_REFRESH_EVIDENCE {}", root.display());
    assert!(records.iter().all(|r|r["passed"]==true),"refresh failures: {}",serde_json::to_string(&records.iter().map(|r|json!({"format":r["format"],"condition":r["condition"],"checks":r["checks"]})).collect::<Vec<_>>()).unwrap());
}

fn native_source_state(source_id: &str) -> Value {
    db::with_db(|conn| Ok(native_source_state_conn(conn, source_id))).unwrap()
}

fn native_source_state_conn(conn: &rusqlite::Connection, source_id: &str) -> Value {
    (|| -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let mut state=serde_json::Map::new();
        for (name,sql) in [
            ("source","SELECT * FROM gr_sources WHERE id=?"),
            ("metadata","SELECT * FROM gr_source_metadata WHERE source_id=?"),
            ("chunks","SELECT * FROM gr_chunks WHERE source_id=? ORDER BY chunk_index"),
            ("blocks","SELECT * FROM gr_document_blocks WHERE source_id=? ORDER BY block_index"),
            ("summaries","SELECT * FROM gr_source_summaries WHERE source_id=? ORDER BY id"),
            ("vectors","SELECT e.* FROM gr_chunk_embeddings e JOIN gr_chunks c ON c.id=e.chunk_id WHERE c.source_id=? ORDER BY e.chunk_id,e.model")
        ] {
            let mut statement=conn.prepare(sql)?;let columns=statement.column_names().map(|s|s.to_string()).collect::<Vec<_>>();
            let rows=statement.query_map([source_id],|row| {let mut object=serde_json::Map::new();for (index,name) in columns.iter().enumerate(){let value=match row.get_ref(index)? {rusqlite::types::ValueRef::Null=>Value::Null,rusqlite::types::ValueRef::Integer(n)=>json!(n),rusqlite::types::ValueRef::Real(n)=>json!(n),rusqlite::types::ValueRef::Text(s)=>json!(String::from_utf8_lossy(s)),rusqlite::types::ValueRef::Blob(s)=>json!(format!("{s:?}"))};object.insert(name.clone(),value);}Ok(Value::Object(object))})?.collect::<Result<Vec<_>,_>>()?;state.insert(name.into(),json!(rows));
        }
        Ok(Value::Object(state))
    })().unwrap()
}

#[tokio::test]
#[ignore = "isolated complex DOCX scope corpus; owns global database"]
async fn complex_docx_metadata_scope_matrix() {
    let input =
        std::path::PathBuf::from(std::env::var_os("GLASSWORK_COMPLEX_SOURCE_INPUT").unwrap());
    let cases: Vec<Value> =
        serde_json::from_slice(&std::fs::read(input.join("manifest.json")).unwrap()).unwrap();
    let root = tempfile::Builder::new()
        .prefix("glasswork-complex-source-")
        .tempdir()
        .unwrap()
        .keep();
    db::init_with_connection(rusqlite::Connection::open(root.join("database.sqlite")).unwrap())
        .unwrap();
    if let Ok(pointer) = std::env::var("GLASSWORK_COMPLEX_SOURCE_ROOT") {
        std::fs::write(pointer, root.to_string_lossy().as_bytes()).unwrap();
    }
    let mut records = Vec::new();
    for repeat in 1..=3 {
        for case in &cases {
            let path = root.join(format!("{}-{repeat}.docx", case["id"].as_str().unwrap()));
            std::fs::copy(case["path"].as_str().unwrap(), &path).unwrap();
            let original = std::fs::read(&path).unwrap();
            let project = format!("complex-{}", uuid::Uuid::new_v4());
            db::with_db(|conn|{let now=chrono::Utc::now().to_rfc3339();conn.execute("INSERT INTO projects(id,name,working_directory,created_at,last_activity_at) VALUES (?,'Complex source',?,?,?)",rusqlite::params![project,root.to_string_lossy(),now,now])?;Ok(())}).unwrap();
            let (source, _) =
                crate::commands::gr_project_documents::index_local_document(&project, &path)
                    .await
                    .unwrap();
            let analysis = gr::analyze_source_ids(
                &project,
                case["query"].as_str().unwrap(),
                "ask",
                std::slice::from_ref(&source.id),
            )
            .unwrap();
            let source_date_scoped = analysis.citations.iter().all(|citation| {
                let header = citation.passage_metadata.source_header.as_ref();
                if case["source_publication"] == "declared" {
                    header.is_some_and(|header| {
                        let stamp = &header.publication_date;
                        stamp.status == gr::GrMetadataStatus::Declared
                            && stamp.declarations.len() == 1
                            && stamp.declarations[0].value == case["source_publication_value"]
                    })
                } else {
                    header.is_none_or(|header| {
                        header.publication_date.status == gr::GrMetadataStatus::Unknown
                    })
                }
            });
            let checks = json!({"source_bytes_unchanged":std::fs::read(&path).unwrap()==original,"required_text_retained":source.content.contains(case["required_text"].as_str().unwrap()),"retrieved":!analysis.citations.is_empty(),"no_unscoped_source_date":source_date_scoped,"no_invented_columns":analysis.citations.iter().all(|c|c.passage_metadata.table_columns.is_empty()),"unknown_table_disclosed":case["unknown_table"]!=true || source.content.contains("[DOCX table scope unknown:")});
            let passed = checks
                .as_object()
                .unwrap()
                .values()
                .all(|v| v == &json!(true));
            records.push(json!({"id":case["id"],"repeat":repeat,"source_sha256":format!("{:x}",Sha256::digest(&original)),"path":path,"source_id":source.id,"checks":checks,"passed":passed,"source_text":source.content,"analysis":analysis}));
            std::fs::write(
                root.join("results.json"),
                serde_json::to_vec_pretty(&records).unwrap(),
            )
            .unwrap();
        }
    }
    println!("COMPLEX_SOURCE_EVIDENCE {}", root.display());
    assert!(
        records.iter().all(|r| r["passed"] == true),
        "complex source failures: {}",
        serde_json::to_string(
            &records
                .iter()
                .map(|r| json!({"id":r["id"],"repeat":r["repeat"],"checks":r["checks"]}))
                .collect::<Vec<_>>()
        )
        .unwrap()
    );
}

#[tokio::test]
#[ignore = "isolated multipage OCR scope fixture; owns global database"]
async fn multipage_ocr_scope_matrix() {
    let input =
        std::path::PathBuf::from(std::env::var_os("GLASSWORK_MULTIPAGE_OCR_INPUT").unwrap());
    let expected: Value =
        serde_json::from_slice(&std::fs::read(input.join("expected.json")).unwrap()).unwrap();
    let root = tempfile::Builder::new()
        .prefix("glasswork-multipage-ocr-")
        .tempdir()
        .unwrap()
        .keep();
    db::init_with_connection(rusqlite::Connection::open(root.join("database.sqlite")).unwrap())
        .unwrap();
    if let Ok(pointer) = std::env::var("GLASSWORK_MULTIPAGE_OCR_ROOT") {
        std::fs::write(pointer, root.to_string_lossy().as_bytes()).unwrap();
    }
    let mut records = Vec::new();
    for repeat in 1..=3 {
        let path = root.join(format!("two-periods-{repeat}.pdf"));
        std::fs::copy(expected["path"].as_str().unwrap(), &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let project = format!("ocr-pages-{}", uuid::Uuid::new_v4());
        db::with_db(|conn|{let now=chrono::Utc::now().to_rfc3339();conn.execute("INSERT INTO projects(id,name,working_directory,created_at,last_activity_at) VALUES (?,'Page scope',?,?,?)",rusqlite::params![project,root.to_string_lossy(),now,now])?;Ok(())}).unwrap();
        let parsed = crate::document_extract::parse_local_document(path.to_str().unwrap())
            .await
            .unwrap();
        let (source, _) =
            crate::commands::gr_project_documents::index_local_document(&project, &path)
                .await
                .unwrap();
        let analysis =
            gr::analyze_source_ids(&project, "Revenue", "ask", std::slice::from_ref(&source.id))
                .unwrap();
        let pages = analysis
            .citations
            .iter()
            .filter_map(|c| c.page_number)
            .collect::<std::collections::HashSet<_>>();
        let scoped = analysis.citations.iter().all(|citation| {
            let Some(page) = citation.page_number else {
                return false;
            };
            let wanted = &expected["pages"][page.to_string()];
            if wanted.is_null() {
                return false;
            }
            let metadata = &citation.passage_metadata;
            metadata.units.status == gr::GrMetadataStatus::Declared
                && metadata.units.declarations.len() == 1
                && metadata.units.declarations[0].value == wanted["units"]
                && metadata.reporting_period.status == gr::GrMetadataStatus::Declared
                && metadata.reporting_period.declarations.len() == 1
                && metadata.reporting_period.declarations[0].value == wanted["period"]
        });
        let checks = json!({"both_pages_cited":pages==std::collections::HashSet::from([1,2]),"page_scoped_units_periods":scoped,"no_cross_page_chunk":parsed.chunks.iter().all(|chunk|!(chunk.text.contains("USD") && chunk.text.contains("EUR"))),"source_unchanged":std::fs::read(&path).unwrap()==bytes,"ocr_disclosed":parsed.telemetry.fallback_reason.as_deref()==Some("PDFium found no text layer on any page")});
        let passed = checks
            .as_object()
            .unwrap()
            .values()
            .all(|v| v == &json!(true));
        records.push(json!({"repeat":repeat,"path":path,"source_sha256":format!("{:x}",Sha256::digest(&bytes)),"source_id":source.id,"checks":checks,"passed":passed,"parsed":parsed,"analysis":analysis}));
        std::fs::write(
            root.join("results.json"),
            serde_json::to_vec_pretty(&records).unwrap(),
        )
        .unwrap();
    }
    println!("MULTIPAGE_OCR_EVIDENCE {}", root.display());
    assert!(
        records.iter().all(|r| r["passed"] == true),
        "multipage OCR failures: {}",
        serde_json::to_string(
            &records
                .iter()
                .map(|r| json!({"repeat":r["repeat"],"checks":r["checks"]}))
                .collect::<Vec<_>>()
        )
        .unwrap()
    );
}
