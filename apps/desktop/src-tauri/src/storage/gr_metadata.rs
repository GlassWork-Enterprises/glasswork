//! Qualified metadata from retained passage structure. No source-wide inference.
use super::gr_types::{
    GrChunk, GrMetadataDeclaration, GrMetadataStamp, GrMetadataStatus, GrPassageMetadata,
    GrTableColumnMetadata,
};

/// Extract only explicit line declarations. Arbitrary dates/numbers in prose
/// are not metadata. These stamps describe declarations in the cited passage;
/// they do not establish applicability to other passages, table columns, or
/// stitched neighbours. Incompatible declarations remain separate evidence.
pub(crate) fn passage_metadata(chunk: &GrChunk) -> GrPassageMetadata {
    let mut metadata = GrPassageMetadata {
        source_version_hash: chunk.source_version_hash.clone(),
        passage_content_hash: Some(super::gr_text::stable_content_hash(&chunk.content)),
        ..Default::default()
    };
    let line_count = chunk.content.lines().count();
    for (line_index, line) in chunk.content.lines().enumerate() {
        if (line_index == 0 && chunk.anchor["startsMidLine"].as_bool() == Some(true))
            || (line_index + 1 == line_count && chunk.anchor["endsMidLine"].as_bool() == Some(true))
        {
            continue;
        }
        let line = line.trim();
        let lower = line.to_ascii_lowercase();
        let declaration = line.split_once(':').or_else(|| {
            if lower.starts_with("published ") {
                Some(("publication date", &line[10..]))
            } else if lower.starts_with("for the year ended ") {
                Some(("reporting period", &line[4..]))
            } else {
                None
            }
        });
        let Some((label, value)) = declaration else {
            continue;
        };
        let stamp = match label.trim().to_ascii_lowercase().as_str() {
            "publication date" | "published date" => &mut metadata.publication_date,
            "reporting period" => &mut metadata.reporting_period,
            "units" | "unit" => &mut metadata.units,
            _ => continue,
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        stamp.declarations.push(GrMetadataDeclaration {
            value: value.to_string(),
            line: line_index + 1,
        });
    }
    classify_stamp(&mut metadata.publication_date, true);
    classify_stamp(&mut metadata.reporting_period, false);
    classify_stamp(&mut metadata.units, false);
    if chunk.anchor["nativeTableScopeUnknown"].as_bool() == Some(true)
        || chunk.content.contains("[DOCX table scope unknown:")
    {
        metadata.table_scope_note = Some(
            "Native table scope was not fully retained by extraction; column applicability is unknown.".into(),
        );
    } else {
        metadata.table_columns = table_columns(chunk);
    }
    metadata
}

fn classify_stamp(stamp: &mut GrMetadataStamp, date: bool) {
    let values = stamp
        .declarations
        .iter()
        .map(|item| item.value.as_str())
        .collect::<std::collections::HashSet<_>>();
    stamp.status = if values.is_empty() {
        GrMetadataStatus::Unknown
    } else if values.len() > 1 {
        GrMetadataStatus::Conflicting
    } else if values.iter().any(|value| {
        value.len() > 160
            || value.contains(['?', '|', ';'])
            || matches!(
                value.to_ascii_lowercase().as_str(),
                "unknown" | "n/a" | "not specified"
            )
            || (date
                && (!["%Y-%m-%d", "%d %B %Y", "%d %b %Y", "%B %d, %Y"]
                    .iter()
                    .any(|format| chrono::NaiveDate::parse_from_str(value, format).is_ok())))
    }) {
        GrMetadataStatus::Ambiguous
    } else {
        GrMetadataStatus::Declared
    };
}

fn table_cells(line: &str) -> Option<Vec<&str>> {
    let line = line.trim();
    // Escaped delimiters need a real table parser; fail to unknown rather than
    // assign a declaration to the wrong column.
    if !line.starts_with('|') || !line.ends_with('|') || line.contains("\\|") {
        return None;
    }
    Some(line[1..line.len() - 1].split('|').map(str::trim).collect())
}

fn table_columns(chunk: &GrChunk) -> Vec<GrTableColumnMetadata> {
    let lines = chunk.content.lines().collect::<Vec<_>>();
    let mut result = Vec::new();
    for index in 0..lines.len().saturating_sub(1) {
        if index == 0 && chunk.anchor["startsMidLine"].as_bool() == Some(true) {
            continue;
        }
        let (Some(headers), Some(separator)) =
            (table_cells(lines[index]), table_cells(lines[index + 1]))
        else {
            continue;
        };
        if headers.len() < 2
            || headers.len() != separator.len()
            || !separator.iter().all(|cell| {
                cell.trim_matches(':').len() >= 3
                    && cell.trim_matches(':').chars().all(|c| c == '-')
            })
        {
            continue;
        }
        let mut end = index + 2;
        while end < lines.len()
            && table_cells(lines[end]).is_some_and(|cells| cells.len() == headers.len())
        {
            end += 1;
        }
        if end == index + 2 {
            continue;
        }
        let mut defaults = Vec::new();
        for adjacent in [index.checked_sub(1), (end < lines.len()).then_some(end)]
            .into_iter()
            .flatten()
        {
            if (adjacent == 0 && chunk.anchor["startsMidLine"].as_bool() == Some(true))
                || (adjacent + 1 == lines.len()
                    && chunk.anchor["endsMidLine"].as_bool() == Some(true))
            {
                continue;
            }
            let text = lines[adjacent].trim();
            let lower = text.to_ascii_lowercase();
            let (value, conditional) = if lower.starts_with("all amounts in ") {
                let value = &text[15..];
                if value
                    .to_ascii_lowercase()
                    .ends_with(" unless otherwise stated.")
                {
                    (&value[..value.len() - 25], true)
                } else {
                    (value.trim_end_matches('.'), false)
                }
            } else if lower.starts_with("units: ") {
                (&text[7..], false)
            } else {
                continue;
            };
            if !value.is_empty() {
                defaults.push((
                    GrMetadataDeclaration {
                        value: value.into(),
                        line: adjacent + 1,
                    },
                    conditional,
                ));
            }
        }
        for (column, header) in headers.iter().enumerate().skip(1) {
            let mut context = GrTableColumnMetadata {
                header_line: index + 1,
                last_line: end,
                column: column + 1,
                header: (*header).into(),
                ..Default::default()
            };
            let base = header.split(['(', '[']).next().unwrap_or(header).trim();
            let upper = base.to_ascii_uppercase();
            let period = upper.strip_prefix("FY").is_some_and(|s| {
                s.trim().len() == 4 && s.trim().bytes().all(|c| c.is_ascii_digit())
            }) || (upper.len() == 7
                && upper.starts_with('Q')
                && matches!(upper.as_bytes()[1], b'1'..=b'4')
                && upper.as_bytes()[2] == b' '
                && upper[3..].bytes().all(|c| c.is_ascii_digit()));
            if period {
                context
                    .reporting_period
                    .declarations
                    .push(GrMetadataDeclaration {
                        value: base.into(),
                        line: index + 1,
                    });
            }
            if let Some((_, suffix)) = header
                .split_once(['(', '['])
                .filter(|_| header.ends_with(')') || header.ends_with(']'))
            {
                let unit = suffix.trim_end_matches([')', ']']).trim();
                // Recognize explicit currency/percentage dimensions only.
                // Other bracketed text may be a note, not a unit.
                if ["USD", "EUR", "GBP", "$", "€", "£", "%", "percent"]
                    .iter()
                    .any(|code| {
                        unit == *code || unit.strip_prefix(code).is_some_and(|s| s.starts_with(' '))
                    })
                {
                    context.units.declarations.push(GrMetadataDeclaration {
                        value: unit.into(),
                        line: index + 1,
                    });
                }
            }
            for (declaration, conditional) in &defaults {
                if !conditional || context.units.declarations.is_empty() {
                    context.units.declarations.push(declaration.clone());
                }
            }
            classify_stamp(&mut context.reporting_period, false);
            classify_stamp(&mut context.units, false);
            result.push(context);
        }
    }
    result
}

/// Bind only to the exact source version captured with the citation. Sources
/// are batch-loaded once by retrieval; this pure join never queries per item.
/// Header context is separate from passage/table declarations, so comparison
/// periods and column units cannot be overwritten by a report-level default.
pub(crate) fn bind_source_headers(
    citations: &mut [super::gr_types::ConversationCitation],
    sources: &[super::gr_types::GrSource],
) {
    let headers = sources
        .iter()
        .filter_map(|source| {
            let version = source.metadata.as_ref()?.content_hash.as_str();
            if version.is_empty() {
                return None;
            }
            let mut header = super::gr_types::GrSourceHeaderMetadata {
                source_version_hash: version.into(),
                ..Default::default()
            };
            let mut title_seen = false;
            let mut title_lines = 0usize;
            let mut declaration_seen = false;
            for (index, line) in source
                .content
                .lines()
                .enumerate()
                .filter(|(_, line)| source.source_type != "pdf" || !line.trim().is_empty())
                .take(8)
            {
                let text = line.trim();
                if text.is_empty() {
                    if title_seen {
                        break;
                    } else {
                        continue;
                    }
                }
                if source.source_type == "pdf"
                    && text
                        .strip_prefix("[page ")
                        .and_then(|v| v.strip_suffix(']'))
                        .is_some_and(|v| !v.is_empty() && v.bytes().all(|ch| ch.is_ascii_digit()))
                {
                    continue;
                }
                if crate::document_extract::is_docx_scope_boundary(text) {
                    break;
                }
                let lower = text.to_ascii_lowercase();
                let declaration = text.split_once(':').or_else(|| {
                    if lower.starts_with("published ") {
                        Some(("publication date", &text[10..]))
                    } else if lower.starts_with("for the year ended ") {
                        Some(("reporting period", &text[4..]))
                    } else {
                        None
                    }
                });
                let recognized = if let Some((label, value)) = declaration {
                    let stamp = match label.trim().to_ascii_lowercase().as_str() {
                        "publication date" | "published date" => Some(&mut header.publication_date),
                        "reporting period" => Some(&mut header.reporting_period),
                        _ => None,
                    };
                    if let Some(stamp) = stamp {
                        if !value.trim().is_empty() {
                            stamp.declarations.push(GrMetadataDeclaration {
                                value: value.trim().into(),
                                line: index + 1,
                            });
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !recognized {
                    // A short title/subtitle stack may precede the header.
                    // Stop at prose, another labeled field, or any body text
                    // after metadata; never scan arbitrary later passages.
                    if declaration_seen
                        || title_lines >= 3
                        || text.chars().count() > 96
                        || text.ends_with('.')
                        || text.contains(':')
                    {
                        break;
                    }
                    title_lines += 1;
                } else {
                    declaration_seen = true;
                }
                title_seen = true;
            }
            if header.publication_date.declarations.is_empty()
                && header.reporting_period.declarations.is_empty()
            {
                return None;
            }
            classify_stamp(&mut header.publication_date, true);
            classify_stamp(&mut header.reporting_period, false);
            Some((source.id.as_str(), header))
        })
        .collect::<std::collections::HashMap<_, _>>();
    for citation in citations {
        citation.passage_metadata.source_header = headers
            .get(citation.source_id.as_str())
            .filter(|header| {
                citation.passage_metadata.source_version_hash.as_deref()
                    == Some(header.source_version_hash.as_str())
            })
            .cloned();
    }
}

#[cfg(test)]
mod metadata_tests {
    use super::super::gr_citations::chunks_to_citations;
    use super::super::gr_types::ConversationCitation;
    use super::*;

    #[test]
    fn document_header_is_version_bound_and_does_not_override_table_scope() {
        let source=super::super::gr_types::GrSource { id:"source".into(),content:"Annual report\nPublished 2026-03-02\nFor the year ended 31 December 2025\n\nPublication date: 2026-07-01".into(),metadata:Some(super::super::gr_types::GrSourceMetadata {content_hash:"v1".into(),..Default::default()}),..Default::default() };
        let chunk = GrChunk {
            source_id: "source".into(),
            source_version_hash: Some("v1".into()),
            content: "| Metric | FY2024 (EUR millions) |\n| --- | --- |\n| Revenue | 12 |".into(),
            ..Default::default()
        };
        let mut citations = chunks_to_citations(&[chunk], "revenue");
        bind_source_headers(&mut citations, std::slice::from_ref(&source));
        let metadata = &citations[0].passage_metadata;
        assert_eq!(
            metadata
                .source_header
                .as_ref()
                .unwrap()
                .publication_date
                .declarations[0]
                .value,
            "2026-03-02"
        );
        assert_eq!(metadata.publication_date.status, GrMetadataStatus::Unknown);
        assert_eq!(
            metadata.table_columns[0].reporting_period.declarations[0].value,
            "FY2024"
        );
        assert_eq!(
            metadata.table_columns[0].units.declarations[0].value,
            "EUR millions"
        );
        citations[0].passage_metadata.source_version_hash = Some("stale".into());
        bind_source_headers(&mut citations, std::slice::from_ref(&source));
        assert!(citations[0].passage_metadata.source_header.is_none());
        let mut conflict = source.clone();
        conflict.content = "Report\nPublished 2026-03-02\nPublished 2026-04-02".into();
        citations[0].passage_metadata.source_version_hash = Some("v1".into());
        bind_source_headers(&mut citations, &[conflict]);
        assert_eq!(
            citations[0]
                .passage_metadata
                .source_header
                .as_ref()
                .unwrap()
                .publication_date
                .status,
            GrMetadataStatus::Conflicting
        );
    }

    #[test]
    fn realistic_metadata_scope_contract() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../fixtures/research/metadata-scope.json"))
                .unwrap();
        let mut results = Vec::new();
        for case in cases.as_array().unwrap() {
            if case["retrievalOnly"].as_bool() == Some(true) {
                continue;
            }
            let chunk = GrChunk {
                content: case["text"].as_str().unwrap().into(),
                ..Default::default()
            };
            let metadata = passage_metadata(&chunk);
            let got = serde_json::to_value(&metadata).unwrap();
            assert_eq!(
                got["publicationDate"]["status"], case["publicationStatus"],
                "{} publication",
                case["id"]
            );
            assert_eq!(
                got["reportingPeriod"]["status"], case["periodStatus"],
                "{} period",
                case["id"]
            );
            let columns = got["tableColumns"]
                .as_array()
                .expect("typed table scope required");
            assert_eq!(
                columns.len(),
                case["columns"].as_array().unwrap().len(),
                "{} column count",
                case["id"]
            );
            for (column, expected) in columns.iter().zip(case["columns"].as_array().unwrap()) {
                assert_eq!(column["column"], expected["column"]);
                assert_eq!(
                    column["units"]["status"], expected["unitStatus"],
                    "{} unit status",
                    case["id"]
                );
                for (field, expected_key) in [("reportingPeriod", "period"), ("units", "unit")] {
                    let values = column[field]["declarations"].as_array().unwrap();
                    if let Some(value) = expected[expected_key].as_str() {
                        assert!(
                            values.iter().any(|d| d["value"] == value),
                            "{} {} missing {}",
                            case["id"],
                            field,
                            value
                        );
                    } else {
                        assert!(
                            values.is_empty(),
                            "{} {} must stay unknown",
                            case["id"],
                            field
                        );
                    }
                }
            }
            results.push(serde_json::json!({"case": case, "metadata": metadata}));
        }
        if let Ok(path) = std::env::var("GLASSWORK_METADATA_SCOPE_RESULTS") {
            std::fs::write(path, serde_json::to_vec_pretty(&results).unwrap()).unwrap();
        }
    }

    #[test]
    fn fallback_chunking_preserves_unicode_lines_and_qualifies_partial_declarations() {
        let text = format!("  Publication date: 2026-03-02\nReporting period: FY2025\nUnits: EUR millions\nRésumé {}", "word ".repeat(300));
        let source = super::super::gr_types::GrSource {
            id: "synthetic".into(),
            content: text.clone(),
            ..Default::default()
        };
        let chunks = super::super::gr_chunking::chunk_source(&source);
        assert!(chunks.len() > 1);
        for chunk in &chunks {
            assert!(text.contains(&chunk.content));
        }
        let first = passage_metadata(&chunks[0]);
        assert_eq!(first.publication_date.status, GrMetadataStatus::Declared);
        assert_eq!(first.reporting_period.status, GrMetadataStatus::Declared);
        assert_eq!(first.units.declarations[0].value, "EUR millions");
        assert_eq!(
            passage_metadata(&chunks[1]).units.status,
            GrMetadataStatus::Unknown
        );
        for (key, content) in [
            ("startsMidLine", "Units: USD"),
            ("endsMidLine", "Units: USD"),
        ] {
            let chunk = GrChunk {
                content: content.into(),
                anchor: serde_json::json!({key: true}),
                ..Default::default()
            };
            assert_eq!(
                passage_metadata(&chunk).units.status,
                GrMetadataStatus::Unknown
            );
        }
        let partial = GrChunk {
            content: "Units: USD\n| Metric | FY2025 |\n| --- | --- |\n| Revenue | 12 |".into(),
            anchor: serde_json::json!({"startsMidLine":true}),
            ..Default::default()
        };
        assert_eq!(
            passage_metadata(&partial).table_columns[0].units.status,
            GrMetadataStatus::Unknown
        );
        let legacy: ConversationCitation = serde_json::from_value(serde_json::json!({
            "id": "old", "sourceId": "old", "sourceTitle": "Old", "location": "page 1", "excerpt": "No declarations", "supportStrength": "medium"
        })).unwrap();
        assert_eq!(legacy.passage_metadata, GrPassageMetadata::default());
    }

    #[test]
    fn passage_stamps_keep_unknowns_conflicts_and_scope() {
        // Oracles are specified independently of classification, including
        // dates that are deliberately not publication dates and mixed units.
        let cases = [
            ("Publication date: 2026-03-02\nReporting period: FY2025\nUnits: USD millions\nRevenue 12", ["declared", "declared", "declared"]),
            ("Imported at: 2026-04-01\nModified at: 2026-03-01\nRevenue 12", ["unknown", "unknown", "unknown"]),
            ("Publication date: 03/04/2026\nReporting period: Q1 2026\nUnits: EUR", ["ambiguous", "declared", "declared"]),
            ("Publication date: 2026-02-30\nUnits: unknown", ["ambiguous", "unknown", "ambiguous"]),
            ("Publication date: 2026-01-01\nPublication date: 2026-02-01", ["conflicting", "unknown", "unknown"]),
            ("Reporting period: FY2024\nReporting period: FY2025\nUnits: USD", ["unknown", "conflicting", "declared"]),
            ("Units: USD millions\nUnits: EUR thousands", ["unknown", "unknown", "conflicting"]),
            ("Definition: customer retention\nThe 2026-01-01 example uses 3 USD.", ["unknown", "unknown", "unknown"]),
            ("Units: USD\nUnits: USD\nReporting period: unknown", ["unknown", "ambiguous", "declared"]),
            ("Reporting period: FY2025; Q1 2026\nUnits: USD | EUR", ["unknown", "ambiguous", "ambiguous"]),
        ];
        let mut observed = Vec::new();
        for (index, (content, expected)) in cases.iter().enumerate() {
            let chunk = GrChunk {
                id: format!("chunk-{index}"),
                source_id: format!("source-{index}"),
                title: format!("Synthetic case {index}"),
                locator: "page 1".into(),
                content: content.to_string(),
                source_version_hash: Some("synthetic-version".into()),
                ..Default::default()
            };
            let citations = chunks_to_citations(&[chunk], "revenue retention");
            let citation = &citations[0];
            let metadata = &citation.passage_metadata;
            let serialized = serde_json::to_value(metadata).unwrap();
            let actual = ["publicationDate", "reportingPeriod", "units"]
                .map(|key| serialized[key]["status"].as_str().unwrap());
            assert_eq!(&actual, expected, "case {index}");
            assert_eq!(
                metadata.source_version_hash.as_deref(),
                Some("synthetic-version")
            );
            for stamp in [
                &metadata.publication_date,
                &metadata.reporting_period,
                &metadata.units,
            ] {
                for declaration in &stamp.declarations {
                    assert!(content
                        .lines()
                        .nth(declaration.line - 1)
                        .unwrap()
                        .ends_with(&declaration.value));
                }
            }
            // Both prompt routes must carry the same qualification, and a
            // stitched neighbour must not supply metadata to this citation.
            for header in [
                super::super::gr_packing::EvidenceHeader::Compact,
                super::super::gr_packing::EvidenceHeader::Detailed,
            ] {
                let pack = super::super::gr_packing::pack_evidence(
                    "revenue",
                    "research",
                    &[super::super::gr_packing::PackableEvidence {
                        citation,
                        packed_text: Some("Units: invented neighbour unit"),
                        number: 1,
                    }],
                    200_000,
                    header,
                );
                assert!(pack
                    .evidence
                    .contains("sourceHeader lines refer to the version-bound source"));
                assert!(pack
                    .evidence
                    .contains(&serde_json::to_string(metadata).unwrap()));
            }
            let record = crate::agent::evidence::EvidenceRecord::from_gr(citation, None);
            assert_eq!(record.metadata["passageMetadata"], serialized);
            assert_eq!(
                record.metadata["originalCitationPassageText"],
                citation.passage_text.as_ref().unwrap().as_str()
            );
            let roundtrip: ConversationCitation =
                serde_json::from_slice(&serde_json::to_vec(citation).unwrap()).unwrap();
            assert_eq!(roundtrip.passage_metadata, *metadata);
            observed.push(serde_json::json!({"case": index + 1, "expected": expected, "citation": citation, "record": record}));
        }
        if let Ok(path) = std::env::var("GLASSWORK_METADATA_RESULTS") {
            std::fs::write(path, serde_json::to_vec_pretty(&observed).unwrap()).unwrap();
        }
    }
}
