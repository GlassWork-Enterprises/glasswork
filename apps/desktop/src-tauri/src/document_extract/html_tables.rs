//! Read-only HTML table capture. No networking, file policy, persistence or
//! financial interpretation: the caller supplies one fetched source snapshot.

use kuchikiki::{traits::TendrilSink, NodeRef};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const MAX_HTML_BYTES: usize = 16 * 1024 * 1024;
const MAX_TABLES: usize = 5_000;
const MAX_ROWS: usize = 20_000;
const MAX_COLUMNS: usize = 1_024;
const MAX_CELLS: usize = 100_000;
const MAX_TEXT_CHARS: usize = 2_000;
const MAX_HEADER_CELLS: usize = 200;
const MAX_OUTPUT_BYTES: usize = 128 * 1024;
const SOURCE_HASH_SCOPE: &str = "ordered_parsed_html_tables_v2";

pub(crate) fn check_output_size(value: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(value)
        .map_err(|error| error.to_string())?
        .len();
    if bytes > MAX_OUTPUT_BYTES {
        return Err(format!("HTML table output is {bytes} bytes, above the {MAX_OUTPUT_BYTES}-byte limit. Request fewer rows/columns (rowLimit/columnLimit), or fewer catalog entries (tableLimit). No cell rows were silently dropped. If explicit header context alone exceeds the limit, this window is unsupported."));
    }
    Ok(())
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TableMode {
    List,
    Read,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TableRequest {
    mode: TableMode,
    table_index: Option<usize>,
    table_offset: Option<usize>,
    table_limit: Option<usize>,
    row_offset: Option<usize>,
    row_limit: Option<usize>,
    column_offset: Option<usize>,
    column_limit: Option<usize>,
    expected_source_hash: Option<String>,
}

pub(crate) fn request_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"properties":{
        "mode":{"type":"string","enum":["list","read"]},
        "tableIndex":{"type":"integer","minimum":0,"description":"Zero-based table index from a tables result. Nested tables have separate indices; read requires this field."},
        "tableOffset":{"type":"integer","minimum":0,"description":"tables/list only: zero-based first table, default 0."},
        "tableLimit":{"type":"integer","minimum":1,"maximum":50,"description":"tables/list only: maximum tables, default 20."},
        "rowOffset":{"type":"integer","minimum":0,"description":"table/read only: zero-based first source row, default 0."},
        "rowLimit":{"type":"integer","minimum":1,"maximum":100,"description":"table/read only: row window size, default 40, maximum 100."},
        "columnOffset":{"type":"integer","minimum":0,"description":"table/read only: zero-based first logical column, default 0."},
        "columnLimit":{"type":"integer","minimum":1,"maximum":50,"description":"table/read only: column window size, default 20, maximum 50."},
        "expectedSourceHash":{"type":"string","description":"Optional sourceHash from the prior page: a versioned revision of all ordered parsed table structure and full normalized cell/caption text and bound adjacent unit notes, not unrelated page text. Each request fetches again; a mismatch fails. rawHtmlHash separately identifies the fetched HTML."}
    },"required":["mode"]})
}

impl TableRequest {
    pub(crate) fn parse(value: Value) -> Result<Self, String> {
        let request: Self = serde_json::from_value(value)
            .map_err(|error| format!("Invalid HTML table request: {error}"))?;
        let bounded = |name: &str, value: Option<usize>, max: usize| {
            if value.is_some_and(|value| value == 0 || value > max) {
                Err(format!("HTML table {name} must be between 1 and {max}"))
            } else {
                Ok(())
            }
        };
        bounded("tableLimit", request.table_limit, 50)?;
        bounded("rowLimit", request.row_limit, 100)?;
        bounded("columnLimit", request.column_limit, 50)?;
        match request.mode {
            TableMode::List
                if request.table_index.is_some()
                    || request.row_offset.is_some()
                    || request.row_limit.is_some()
                    || request.column_offset.is_some()
                    || request.column_limit.is_some() =>
            {
                return Err("tables/list accepts tableOffset and tableLimit; use table/read with tableIndex for cells".into());
            }
            TableMode::Read if request.table_index.is_none() => {
                return Err("HTML table/read requires tableIndex from a tables/list result".into());
            }
            TableMode::Read if request.table_offset.is_some() || request.table_limit.is_some() => {
                return Err("table/read accepts rowOffset/rowLimit and columnOffset/columnLimit, not tableOffset/tableLimit".into());
            }
            _ => {}
        }
        Ok(request)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Cell {
    row_index: usize,
    column_index: usize,
    #[serde(skip_serializing_if = "is_one")]
    row_span: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    declared_row_span: Option<usize>,
    #[serde(skip_serializing_if = "is_one")]
    column_span: usize,
    #[serde(skip_serializing_if = "is_false")]
    is_header: bool,
    #[serde(skip_serializing_if = "is_body_section")]
    section: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
    text: String,
    #[serde(skip_serializing_if = "is_zero")]
    omitted_text_chars: usize,
    #[serde(skip_serializing_if = "is_false")]
    hidden: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    nested_table_indices: Vec<usize>,
}

fn is_one(value: &usize) -> bool {
    *value == 1
}
fn is_zero(value: &usize) -> bool {
    *value == 0
}
fn is_false(value: &bool) -> bool {
    !value
}
fn is_body_section(value: &str) -> bool {
    value == "tbody"
}

fn tag(node: &NodeRef) -> &str {
    node.as_element()
        .map_or("", |element| element.name.local.as_ref())
}

fn nearest_table(node: &NodeRef) -> Option<NodeRef> {
    node.ancestors().find(|ancestor| tag(ancestor) == "table")
}

fn attr(node: &NodeRef, name: &str) -> Option<String> {
    node.as_element()?
        .attributes
        .borrow()
        .get(name)
        .map(str::to_string)
}

fn own_hidden(node: &NodeRef) -> bool {
    let style = attr(node, "style").unwrap_or_default().to_ascii_lowercase();
    let style = style.split_whitespace().collect::<String>();
    attr(node, "hidden").is_some()
        || style.contains("display:none")
        || style.contains("visibility:hidden")
}

fn hidden(node: &NodeRef) -> bool {
    own_hidden(node) || node.ancestors().any(|ancestor| own_hidden(&ancestor))
}

// Walk iteratively. Nested table text belongs to its own table, not its parent
// cell; hidden XBRL definition popups and script/style text are not cell values.
fn full_cell_text(node: &NodeRef) -> String {
    let mut stack = vec![node.clone()];
    let mut text = String::new();
    while let Some(current) = stack.pop() {
        if own_hidden(&current)
            || matches!(tag(&current), "script" | "style" | "template" | "noscript")
            || (current != *node && tag(&current) == "table")
        {
            continue;
        }
        if let Some(value) = current.as_text() {
            text.push_str(&value.borrow());
        } else {
            if matches!(tag(&current), "br" | "p" | "div" | "li") {
                text.push(' ');
            }
            stack.extend(current.children().collect::<Vec<_>>().into_iter().rev());
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cell_text(node: &NodeRef) -> (String, usize) {
    let text = full_cell_text(node);
    let count = text.chars().count();
    (
        text.chars().take(MAX_TEXT_CHARS).collect(),
        count.saturating_sub(MAX_TEXT_CHARS),
    )
}

fn owned_rows(table: &NodeRef) -> Vec<NodeRef> {
    table
        .descendants()
        .filter(|node| tag(node) == "tr" && nearest_table(node).as_ref() == Some(table))
        .collect()
}

fn caption(table: &NodeRef) -> (String, usize) {
    table
        .children()
        .find(|node| tag(node) == "caption")
        .map(|node| cell_text(&node))
        .unwrap_or_default()
}

/// Collect only an immediately preceding, explicit unit note. EDGAR wraps
/// tables in one neutral div; permit that single wrapper, without scanning
/// arbitrary earlier prose or neighboring statements.
fn adjacent_unit_note(table: &NodeRef) -> Option<String> {
    static UNIT_NOTE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^\(in (?:thousands|millions|billions)(?:, except (?:share and )?per share amounts)?\)$").unwrap()
    });
    let mut start = table.clone();
    for depth in 0..2 {
        let mut previous = start.previous_sibling();
        for _ in 0..10 {
            let Some(node) = previous else { break };
            previous = node.previous_sibling();
            if tag(&node) == "table" || node.descendants().any(|child| tag(&child) == "table") {
                return None;
            }
            if hidden(&node) {
                continue;
            }
            let text = full_cell_text(&node);
            if UNIT_NOTE.is_match(&text) {
                return Some(text);
            }
            if !text.is_empty() && !text.eq_ignore_ascii_case("(unaudited)") {
                return None;
            }
        }
        if previous.is_some() || depth == 1 {
            break;
        }
        start = start.parent().filter(|node| tag(node) == "div")?;
    }
    None
}

fn span(cell: &NodeRef, name: &str, default: usize) -> Result<usize, String> {
    match attr(cell, name) {
        None => Ok(default),
        Some(raw) => raw.trim().parse::<usize>().map_err(|_| {
            let preview = raw.chars().take(120).collect::<String>();
            format!("Invalid {name} value '{preview}' in HTML table (attribute preview capped at 120 characters); no cell positions were guessed")
        }),
    }
}

// Hash fields are length-prefixed, so different cell/row boundaries cannot
// collide through concatenation. This covers the full table collection, not
// only the displayed window or text prefixes, and ignores unrelated page churn.
fn table_revision_hash(tables: &[NodeRef]) -> String {
    fn field(hash: &mut Sha256, value: &str) {
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value.as_bytes());
    }
    fn number(hash: &mut Sha256, value: usize) {
        hash.update((value as u64).to_le_bytes());
    }
    let table_indices = tables
        .iter()
        .enumerate()
        .map(|(index, node)| (std::rc::Rc::as_ptr(&node.0) as usize, index))
        .collect::<std::collections::HashMap<_, _>>();
    let nested_by_cell = nested_tables_by_cell(tables);
    let mut hash = Sha256::new();
    field(&mut hash, SOURCE_HASH_SCOPE);
    number(&mut hash, tables.len());
    for table in tables {
        let parent = nearest_table(table).and_then(|node| {
            table_indices
                .get(&(std::rc::Rc::as_ptr(&node.0) as usize))
                .copied()
        });
        field(&mut hash, &format!("{parent:?}"));
        field(&mut hash, &attr(table, "id").unwrap_or_default());
        field(&mut hash, if hidden(table) { "hidden" } else { "visible" });
        field(
            &mut hash,
            &table
                .children()
                .find(|node| tag(node) == "caption")
                .map(|node| full_cell_text(&node))
                .unwrap_or_default(),
        );
        field(&mut hash, &adjacent_unit_note(table).unwrap_or_default());
        let rows = owned_rows(table);
        number(&mut hash, rows.len());
        let mut previous_group = None;
        let mut group_index = 0;
        for row in rows {
            let group = row.parent();
            if group != previous_group {
                group_index += 1;
                previous_group = group.clone();
            }
            number(&mut hash, group_index);
            field(&mut hash, group.as_ref().map_or("", tag));
            field(&mut hash, if hidden(&row) { "hidden" } else { "visible" });
            let cells = row
                .children()
                .filter(|node| matches!(tag(node), "td" | "th"))
                .collect::<Vec<_>>();
            number(&mut hash, cells.len());
            for cell in cells {
                field(&mut hash, tag(&cell));
                for name in ["rowspan", "colspan"] {
                    let raw = attr(&cell, name).unwrap_or_else(|| "1".into());
                    let canonical = raw
                        .trim()
                        .parse::<usize>()
                        .map(|value| value.to_string())
                        .unwrap_or_else(|_| raw.trim().to_string());
                    field(&mut hash, &canonical);
                }
                field(&mut hash, &attr(&cell, "scope").unwrap_or_default());
                field(
                    &mut hash,
                    if own_hidden(&cell) {
                        "hidden"
                    } else {
                        "visible"
                    },
                );
                field(&mut hash, &full_cell_text(&cell));
                let nested = nested_by_cell
                    .get(&(std::rc::Rc::as_ptr(&cell.0) as usize))
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                number(&mut hash, nested.len());
                for index in nested {
                    number(&mut hash, *index);
                }
            }
        }
    }
    format!("{:x}", hash.finalize())
}

fn nested_tables_by_cell(tables: &[NodeRef]) -> std::collections::HashMap<usize, Vec<usize>> {
    let mut result = std::collections::HashMap::<usize, Vec<usize>>::new();
    for (index, nested) in tables.iter().enumerate() {
        if let Some(cell) = nested
            .ancestors()
            .find(|node| matches!(tag(node), "td" | "th"))
        {
            result
                .entry(std::rc::Rc::as_ptr(&cell.0) as usize)
                .or_default()
                .push(index);
        }
    }
    result
}

fn capture_cells(table: &NodeRef, tables: &[NodeRef]) -> Result<(usize, usize, Vec<Cell>), String> {
    let rows = owned_rows(table);
    if rows.len() > MAX_ROWS {
        return Err(format!(
            "HTML table exceeds the {MAX_ROWS}-row extraction limit"
        ));
    }
    let mut group_ends = vec![rows.len(); rows.len()];
    for index in (0..rows.len().saturating_sub(1)).rev() {
        group_ends[index] = if rows[index].parent() == rows[index + 1].parent() {
            group_ends[index + 1]
        } else {
            index + 1
        };
    }
    let mut nested_by_cell = nested_tables_by_cell(tables);
    let mut cells = Vec::new();
    let mut occupied_until = vec![0usize; MAX_COLUMNS];
    let mut column_count = 0;
    for (row_index, row) in rows.iter().enumerate() {
        let group = row.parent();
        let group_end = group_ends[row_index];
        let section = group.as_ref().map_or("", tag).to_string();
        let mut column = 0usize;
        for node in row
            .children()
            .filter(|node| matches!(tag(node), "td" | "th"))
        {
            let column_span = span(&node, "colspan", 1)?;
            let declared_row_span = span(&node, "rowspan", 1)?;
            let row_span = if declared_row_span == 0 {
                group_end - row_index
            } else {
                declared_row_span.min(group_end - row_index)
            };
            if column_span == 0 || column_span > MAX_COLUMNS {
                return Err(format!(
                    "HTML table colspan must be between 1 and {MAX_COLUMNS}"
                ));
            }
            while column < MAX_COLUMNS && occupied_until[column] > row_index {
                column += 1;
            }
            let end = column.saturating_add(column_span);
            if end > MAX_COLUMNS {
                return Err(format!(
                    "HTML table exceeds the {MAX_COLUMNS}-column extraction limit"
                ));
            }
            if occupied_until[column..end]
                .iter()
                .any(|until| *until > row_index)
            {
                return Err(
                    "Overlapping HTML table spans are ambiguous; no cell positions were guessed"
                        .into(),
                );
            }
            occupied_until[column..end].fill(row_index + row_span);
            let (text, omitted_text_chars) = cell_text(&node);
            cells.push(Cell {
                row_index,
                column_index: column,
                row_span,
                declared_row_span: (declared_row_span != row_span).then_some(declared_row_span),
                column_span,
                is_header: tag(&node) == "th",
                section: section.clone(),
                scope: attr(&node, "scope"),
                text,
                omitted_text_chars,
                hidden: hidden(row) || own_hidden(&node),
                nested_table_indices: nested_by_cell
                    .remove(&(std::rc::Rc::as_ptr(&node.0) as usize))
                    .unwrap_or_default(),
            });
            if cells.len() > MAX_CELLS {
                return Err(format!(
                    "HTML table exceeds the {MAX_CELLS}-cell extraction limit"
                ));
            }
            column = end;
            column_count = column_count.max(end);
        }
    }
    Ok((rows.len(), column_count, cells))
}

/// Every index belongs to this exact source hash. The caller may fetch again;
/// expectedSourceHash protects paging against a changing remote document.
pub(crate) fn extract(
    html: &str,
    source_url: &str,
    request: &TableRequest,
) -> Result<Value, String> {
    if html.len() > MAX_HTML_BYTES {
        return Err(format!(
            "HTML table source exceeds the {MAX_HTML_BYTES}-byte extraction limit"
        ));
    }
    let raw_html_hash = format!("{:x}", Sha256::digest(html.as_bytes()));
    let document = kuchikiki::parse_html().one(html).document_node;
    let tables = document
        .descendants()
        .filter(|node| tag(node) == "table")
        .take(MAX_TABLES + 1)
        .collect::<Vec<_>>();
    if tables.len() > MAX_TABLES {
        return Err(format!(
            "HTML source exceeds the {MAX_TABLES}-table extraction limit"
        ));
    }
    let source_hash = table_revision_hash(&tables);
    if request
        .expected_source_hash
        .as_ref()
        .is_some_and(|expected| expected != &source_hash)
    {
        return Err("HTML table content or structure changed since the prior page (sourceHash mismatch). List tables again; indices belong to the parsed table revision, not outside-page boilerplate".into());
    }
    let mut result = json!({
        "sourceUrl":source_url,"sourceHash":source_hash,"sourceHashScope":SOURCE_HASH_SCOPE,"rawHtmlHash":raw_html_hash,"tableCount":tables.len(),
        "indexBase":0,"sourceScope":"fetched_static_html","freshFetchRequired":true,
        "cellDefaults":{"rowSpan":1,"columnSpan":1,"isHeader":false,"hidden":false,"section":"tbody","scope":null,"nestedTableIndices":[],"omittedTextChars":0},
        "declaredRowSpanDefault":"same as the effective rowSpan (which defaults to 1)",
        "limitations":["Static HTML tables only; no JavaScript execution, image/OCR table extraction or CSS layout computation.","Cell text is normalized whitespace; source numeric strings, headers and spans are not interpreted as financial facts.","Nested tables are indexed separately and excluded from parent-cell text. Hidden inline content is excluded; external CSS visibility is not evaluated.","sourceHash covers every parsed table in order: full normalized cell/caption text, bound adjacent unit notes, table IDs, row groups, spans, header/scope/visibility and nesting, including data outside this window or text prefix. Outside-table prose/scripts and unrelated attributes are excluded; rawHtmlHash identifies the full fetched HTML. Paging refetches; pass expectedSourceHash to reject table revisions."]
    });
    match request.mode {
        TableMode::List => {
            let start = request.table_offset.unwrap_or(0).min(tables.len());
            let end = start
                .saturating_add(request.table_limit.unwrap_or(20))
                .min(tables.len());
            let entries = tables[start..end].iter().enumerate().map(|(offset, table)| {
                let (caption, omitted) = caption(table);
                let rows = owned_rows(table);
                // Financial publishers often begin with an empty sizing row.
                // Show meaningful source rows without inferring header semantics.
                let preview = rows.iter().enumerate().filter_map(|(row_index,row)| {
                    let cells = row.children().filter(|cell| matches!(tag(cell),"td"|"th")).take(6)
                        .map(|cell| cell_text(&cell).0.chars().take(120).collect::<String>()).collect::<Vec<_>>();
                    cells.iter().any(|text| !text.is_empty()).then(|| json!({"rowIndex":row_index,"cells":cells}))
                }).take(2).collect::<Vec<_>>();
                json!({"tableIndex":start+offset,"caption":caption,"captionOmittedChars":omitted,
                    "htmlId":attr(table,"id"),"rowCount":rows.len(),"hidden":hidden(table),
                    "previewRows":preview,
                    "parentTableIndex":nearest_table(table).and_then(|parent| tables.iter().position(|candidate| candidate == &parent))})
            }).collect::<Vec<_>>();
            result["previewsArePartial"] = json!(true);
            result["previewLimits"] = json!({"rows":2,"cellsPerRow":6,"charsPerCell":120});
            result["tables"] = json!(entries);
            result["tableOffset"] = json!(start);
            result["nextTableOffset"] = json!((end < tables.len()).then_some(end));
            result["truncated"] = json!(start > 0 || end < tables.len());
        }
        TableMode::Read => {
            let index = request.table_index.expect("validated read index");
            let table = tables.get(index).ok_or_else(|| {
                format!(
                    "HTML tableIndex {index} does not exist; source has {} tables",
                    tables.len()
                )
            })?;
            let (rows, columns, cells) = capture_cells(table, &tables)?;
            let r0 = request.row_offset.unwrap_or(0).min(rows);
            let r1 = r0.saturating_add(request.row_limit.unwrap_or(40)).min(rows);
            let c0 = request.column_offset.unwrap_or(0).min(columns);
            let c1 = c0
                .saturating_add(request.column_limit.unwrap_or(20))
                .min(columns);
            let in_columns =
                |cell: &&Cell| cell.column_index < c1 && cell.column_index + cell.column_span > c0;
            let selected = cells
                .iter()
                .filter(in_columns)
                .filter(|cell| cell.row_index < r1 && cell.row_index + cell.row_span > r0)
                .collect::<Vec<_>>();
            let headers = cells
                .iter()
                .filter(in_columns)
                .filter(|cell| cell.is_header || cell.section == "thead")
                .collect::<Vec<_>>();
            let omitted_text = selected
                .iter()
                .map(|cell| cell.omitted_text_chars)
                .sum::<usize>();
            let (caption, caption_omitted) = caption(table);
            result["table"] = json!({"tableIndex":index,"caption":caption,"captionOmittedChars":caption_omitted,"adjacentUnitNote":adjacent_unit_note(table),
                "htmlId":attr(table,"id"),"hidden":hidden(table),"rowCount":rows,"columnCount":columns,"cellCount":cells.len(),
                "rowOffset":r0,"columnOffset":c0,"returnedRows":r1-r0,"returnedColumns":c1-c0,
                "nextRowOffset":(r1<rows).then_some(r1),"nextColumnOffset":(c1<columns).then_some(c1),
                "cells":selected,"headerCells":headers.iter().take(MAX_HEADER_CELLS).collect::<Vec<_>>(),
                "omittedHeaderCells":headers.len().saturating_sub(MAX_HEADER_CELLS),"omittedCellTextChars":omitted_text,
                "spanNote":"One record per source cell, at its origin. Spans are effective within the row group; cells overlapping a page can originate before its offsets. Header cells are explicit th/thead only; no financial header inference."});
            result["truncated"] = json!(
                r0 > 0
                    || r1 < rows
                    || c0 > 0
                    || c1 < columns
                    || omitted_text > 0
                    || caption_omitted > 0
                    || headers.len() > MAX_HEADER_CELLS
            );
        }
    }
    check_output_size(&result)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIXTURE: &str = include_str!("../../fixtures/html/financial-tables.html");

    fn read(html: &str, request: Value) -> Value {
        extract(
            html,
            "https://issuer.example/financials",
            &TableRequest::parse(request).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn financial_headers_spans_and_exact_numeric_text_survive() {
        let result = read(FIXTURE, json!({"mode":"read","tableIndex":0}));
        let table = &result["table"];
        assert_eq!(table["rowCount"], 5);
        assert_eq!(table["columnCount"], 5);
        let cells = table["cells"].as_array().unwrap();
        assert_eq!(cells[0]["rowSpan"], 2);
        assert_eq!(cells[1]["columnSpan"], 2);
        assert_eq!(cells[3]["columnIndex"], 1);
        let text: Vec<_> = cells
            .iter()
            .map(|cell| cell["text"].as_str().unwrap())
            .collect();
        assert!(text.contains(&"Revenue"));
        assert!(text.contains(&"$60,801"));
        assert!(text.contains(&"(123)"));
        assert!(text.contains(&"—"));
        assert!(text.contains(&"1,234.50"));
        assert!(!text.iter().any(|text| text.contains("unrelated hidden")));
        assert_eq!(result["truncated"], false);
    }

    #[test]
    fn nested_tables_have_separate_indices_without_double_counting_rows_or_text() {
        let list = read(FIXTURE, json!({"mode":"list"}));
        assert_eq!(list["tableCount"], 4);
        assert_eq!(list["tables"][2]["parentTableIndex"], 1);
        let outer = read(FIXTURE, json!({"mode":"read","tableIndex":1}));
        assert_eq!(outer["table"]["rowCount"], 1);
        assert_eq!(outer["table"]["columnCount"], 2);
        assert_eq!(outer["table"]["cells"][0]["text"], "Outer notes End notes");
        assert_eq!(outer["table"]["cells"][0]["nestedTableIndices"], json!([2]));
        let inner = read(FIXTURE, json!({"mode":"read","tableIndex":2}));
        assert_eq!(
            inner["table"]["rowCount"], 3,
            "HTML5 parser closes omitted tr/td tags"
        );
        assert_eq!(inner["table"]["cells"][5]["text"], "2");
    }

    #[test]
    fn row_and_column_pages_keep_origin_coordinates_spans_and_header_context() {
        let result = read(
            FIXTURE,
            json!({"mode":"read","tableIndex":0,"rowOffset":1,"rowLimit":2,"columnOffset":0,"columnLimit":2}),
        );
        let table = &result["table"];
        assert_eq!(table["nextRowOffset"], 3);
        assert_eq!(table["nextColumnOffset"], 2);
        assert_eq!(
            table["cells"][0]["rowIndex"], 0,
            "overlapping rowspan retains its original position"
        );
        assert_eq!(table["cells"][0]["rowSpan"], 2);
        assert!(!table["headerCells"].as_array().unwrap().is_empty());
        assert_eq!(result["truncated"], true);
        let groups = read(FIXTURE, json!({"mode":"read","tableIndex":3}));
        assert_eq!(groups["table"]["cells"][1]["declaredRowSpan"], 0);
        assert_eq!(groups["table"]["cells"][1]["rowSpan"], 2);
        assert_eq!(
            groups["table"]["cells"][4]["columnIndex"], 0,
            "rowspan=0 ends with tbody"
        );
    }

    #[test]
    fn paging_reaches_financial_rows_beyond_the_prose_excerpt_limit() {
        let mut html = "<table><tr><th>Period</th><th>Revenue</th></tr>".to_string();
        for row in 0..500 {
            html.push_str(&format!(
                "<tr><td>Period {row}</td><td>{}</td></tr>",
                1000 + row
            ));
        }
        html.push_str("</table>");
        assert!(html.len() > 8_000);
        let result = read(
            &html,
            json!({"mode":"read","tableIndex":0,"rowOffset":490,"rowLimit":20}),
        );
        assert_eq!(result["table"]["rowCount"], 501);
        assert_eq!(result["table"]["cells"][21]["text"], "1499");
        assert_eq!(result["table"]["nextRowOffset"], Value::Null);
        assert_eq!(result["table"]["headerCells"][0]["text"], "Period");
    }

    #[test]
    fn limits_and_source_drift_are_explicit() {
        for request in [
            json!({"mode":"read"}),
            json!({"mode":"list","rowOffset":1}),
            json!({"mode":"read","tableIndex":0,"rowLimit":101}),
            json!({"mode":"read","tableIndex":0,"columnLimit":0}),
            json!({"mode":"read","tableIndex":-1}),
        ] {
            assert!(TableRequest::parse(request).is_err());
        }
        let list = read(FIXTURE, json!({"mode":"list","tableLimit":1}));
        assert_eq!(list["nextTableOffset"], 1);
        assert_eq!(list["truncated"], true);
        let request = TableRequest::parse(
            json!({"mode":"read","tableIndex":0,"expectedSourceHash":list["sourceHash"]}),
        )
        .unwrap();
        assert!(extract(FIXTURE, "https://issuer.example", &request).is_ok());
        assert!(extract(
            &FIXTURE.replace("60,801", "60,802"),
            "https://issuer.example",
            &request
        )
        .unwrap_err()
        .contains("sourceHash mismatch"));
        let large = format!(
            "<table><tr><td>{}</td></tr></table>",
            "x".repeat(MAX_TEXT_CHARS + 10)
        );
        let result = read(&large, json!({"mode":"read","tableIndex":0}));
        assert_eq!(result["table"]["omittedCellTextChars"], 10);
        assert_eq!(result["truncated"], true);
        let invalid_span = TableRequest::parse(json!({"mode":"read","tableIndex":0})).unwrap();
        assert!(extract(
            "<table><tr><td colspan=999999>x</table>",
            "https://issuer.example",
            &invalid_span
        )
        .is_err());
        let empty = read("<p>JavaScript application</p>", json!({"mode":"list"}));
        assert_eq!(empty["tableCount"], 0);
        assert_eq!(empty["truncated"], false);
    }

    #[test]
    fn table_revision_ignores_outside_page_churn_but_retains_raw_provenance() {
        let before = "<html><head><script>nonce='first'</script></head><body><p>Retrieved at 12:00</p><table><caption>Results</caption><tr><th>Revenue</th><td>123</td></tr></table><footer>request A</footer></body></html>";
        let after = before
            .replace("first", "second")
            .replace("12:00", "12:01")
            .replace("request A", "request B");
        let original = read(before, json!({"mode":"list"}));
        let updated = read(&after, json!({"mode":"list"}));
        assert_eq!(original["sourceHash"], updated["sourceHash"]);
        assert_ne!(original["rawHtmlHash"], updated["rawHtmlHash"]);
        assert_eq!(updated["sourceHashScope"], "ordered_parsed_html_tables_v2");
        let request = TableRequest::parse(
            json!({"mode":"read","tableIndex":0,"expectedSourceHash":original["sourceHash"]}),
        )
        .unwrap();
        assert!(extract(&after, "https://issuer.example", &request).is_ok());
        let changed = after.replace("123", "124");
        assert!(extract(&changed, "https://issuer.example", &request)
            .unwrap_err()
            .contains("sourceHash mismatch"));
    }

    #[test]
    fn table_revision_covers_unreturned_rows_columns_tables_and_full_text() {
        let original = format!("<table><tr><td>visible</td><td>off-column 100</td></tr><tr><td>{}A</td><td>off-row 200</td></tr></table><table><tr><td>other-table 300</td></tr></table>","x".repeat(MAX_TEXT_CHARS+1));
        let first = read(
            &original,
            json!({"mode":"read","tableIndex":0,"rowLimit":1,"columnLimit":1}),
        );
        let request = TableRequest::parse(json!({"mode":"read","tableIndex":0,"rowLimit":1,"columnLimit":1,"expectedSourceHash":first["sourceHash"]})).unwrap();
        for changed in [
            original.replace("off-column 100", "off-column 101"),
            original.replace("off-row 200", "off-row 201"),
            original.replace("other-table 300", "other-table 301"),
            original.replace("A</td>", "B</td>"),
        ] {
            let without_guard = read(
                &changed,
                json!({"mode":"read","tableIndex":0,"rowLimit":1,"columnLimit":1}),
            );
            assert_eq!(
                first["table"]["cells"], without_guard["table"]["cells"],
                "returned cells alone cannot prove revision identity"
            );
            assert_ne!(first["sourceHash"], without_guard["sourceHash"]);
            assert!(extract(&changed, "https://issuer.example", &request)
                .unwrap_err()
                .contains("sourceHash mismatch"));
        }
    }

    #[test]
    fn table_revision_covers_spans_header_scope_group_boundaries_and_order() {
        let first = "<table id='first'><caption>Quarterly results</caption><tbody><tr><th scope='row' rowspan='0'>Revenue</th><td colspan='2'>100</td></tr><tr><td>200</td><td>300</td></tr></tbody></table>";
        let second = "<table id='second'><tr><td>400</td></tr></table>";
        let original = format!("{first}{second}");
        let result = read(&original, json!({"mode":"list"}));
        for changed in [
            original.replace("colspan='2'", "colspan='1'"),
            original.replace("rowspan='0'", "rowspan='1'"),
            original.replace("scope='row'", "scope='col'"),
            original.replace("Quarterly results", "Annual results"),
            original.replace("<th ", "<td ").replace("</th>", "</td>"),
            original.replace("<tr><td>200", "</tbody><tbody><tr><td>200"),
            format!("{second}{first}"),
        ] {
            assert_ne!(
                result["sourceHash"],
                read(&changed, json!({"mode":"list"}))["sourceHash"]
            );
        }
        let nested_first =
            "<table><tr><td><table><tr><td>nested</td></tr></table></td><td></td></tr></table>";
        let nested_second =
            "<table><tr><td></td><td><table><tr><td>nested</td></tr></table></td></tr></table>";
        assert_ne!(
            read(nested_first, json!({"mode":"list"}))["sourceHash"],
            read(nested_second, json!({"mode":"list"}))["sourceHash"]
        );
    }

    #[test]
    fn oversized_table_results_fail_explicitly_and_smaller_windows_recover() {
        let row = format!("<tr><td>{}</td></tr>", "x".repeat(MAX_TEXT_CHARS));
        let html = format!("<table>{}</table>", row.repeat(100));
        let request =
            TableRequest::parse(json!({"mode":"read","tableIndex":0,"rowLimit":100})).unwrap();
        let error = extract(&html, "https://issuer.example", &request).unwrap_err();
        assert!(error.contains("131072-byte limit"));
        assert!(error.contains("rowLimit/columnLimit"));
        let recovered = read(&html, json!({"mode":"read","tableIndex":0,"rowLimit":10}));
        assert_eq!(recovered["table"]["returnedRows"], 10);
        assert_eq!(recovered["table"]["nextRowOffset"], 10);
        assert!(serde_json::to_vec_pretty(&recovered).unwrap().len() <= MAX_OUTPUT_BYTES);
        let bad_attribute = format!(
            "<table><tr><td colspan='{}'>x</td></tr></table>",
            "x".repeat(10_000)
        );
        let error = extract(&bad_attribute, "https://issuer.example", &request).unwrap_err();
        assert!(error.len() < 400);
    }

    #[test]
    fn sparse_cell_encoding_declares_defaults_without_dropping_blank_cells_or_spans() {
        let result = read(
            "<table><tr><td></td><td rowspan='2' colspan='2'>12</td></tr></table>",
            json!({"mode":"read","tableIndex":0}),
        );
        assert_eq!(
            result["cellDefaults"],
            json!({"rowSpan":1,"columnSpan":1,"isHeader":false,"hidden":false,"section":"tbody","scope":null,"nestedTableIndices":[],"omittedTextChars":0})
        );
        assert_eq!(
            result["declaredRowSpanDefault"],
            "same as the effective rowSpan (which defaults to 1)"
        );
        assert_eq!(
            result["table"]["cells"][0],
            json!({"rowIndex":0,"columnIndex":0,"text":""})
        );
        assert_eq!(result["table"]["cells"].as_array().unwrap().len(), 2);
        assert_eq!(
            result["table"]["cells"][1],
            json!({"rowIndex":0,"columnIndex":1,"text":"12","columnSpan":2,"declaredRowSpan":2})
        );
        let source = read(FIXTURE, json!({"mode":"read","tableIndex":0}));
        assert_eq!(source["table"]["cells"][0]["isHeader"], true);
        assert_eq!(source["table"]["cells"][0]["section"], "thead");
        assert_eq!(source["table"]["cells"][0]["rowSpan"], 2);
        assert!(
            source["table"]["cells"][0].get("declaredRowSpan").is_none(),
            "same-as-effective is explicitly declared once in the receipt"
        );
    }

    /// Offline only: point GLASSWORK_META_HTML_ROOT at the existing Kimi
    /// checkpoint containing pr/ and filings/. Source facts/coordinates below
    /// were independently checked in that saved markup, not inferred by this
    /// extractor. Timings are observations, never brittle pass/fail thresholds.
    #[test]
    #[ignore = "requires the user-owned saved META research HTML, no network"]
    fn saved_meta_html_table_capture_probe() {
        let root = std::path::PathBuf::from(
            std::env::var("GLASSWORK_META_HTML_ROOT").expect("set GLASSWORK_META_HTML_ROOT"),
        );
        let cases = [
            (
                "pr/meta_2026-07-29.htm",
                1,
                25,
                7,
                "2026",
                "60,801",
                "117,111",
            ),
            (
                "pr/meta_2022-10-26.htm",
                1,
                31,
                7,
                "2022",
                "27,714",
                "84,444",
            ),
            (
                "filings/meta-20260630.htm",
                6,
                21,
                3,
                "2026",
                "60,801",
                "117,111",
            ),
            (
                "filings/meta-20220930.htm",
                6,
                27,
                3,
                "2022",
                "27,714",
                "84,444",
            ),
        ];
        for (relative, index, rows, revenue_row, year, quarter_revenue, ytd_revenue) in cases {
            let html = std::fs::read_to_string(root.join(relative)).unwrap();
            let started = std::time::Instant::now();
            let list = read(&html, json!({"mode":"list","tableLimit":50}));
            let list_ms = started.elapsed().as_secs_f64() * 1000.0;
            let started = std::time::Instant::now();
            let result = read(
                &html,
                json!({"mode":"read","tableIndex":index,"rowLimit":100,"columnLimit":50,"expectedSourceHash":list["sourceHash"]}),
            );
            let capture_ms = started.elapsed().as_secs_f64() * 1000.0;
            let table = &result["table"];
            assert_eq!(table["rowCount"], rows, "{relative}");
            assert_eq!(table["columnCount"], 24, "{relative}");
            let cell = |row: u64, column: u64| {
                table["cells"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|cell| cell["rowIndex"] == row && cell["columnIndex"] == column)
                    .unwrap()
            };
            assert_eq!(cell(revenue_row, 0)["text"], "Revenue", "{relative}");
            assert_eq!(cell(revenue_row, 4)["text"], quarter_revenue, "{relative}");
            assert_eq!(cell(revenue_row, 16)["text"], ytd_revenue, "{relative}");
            assert_eq!(cell(revenue_row - 1, 3)["text"], year, "{relative}");
            assert_eq!(cell(revenue_row - 1, 3)["columnSpan"], 3, "{relative}");
            assert!(
                cell(revenue_row - 2, 3)["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("Three Months Ended"),
                "{relative}"
            );
            assert_eq!(cell(revenue_row - 2, 3)["columnSpan"], 9, "{relative}");
            assert_eq!(result["truncated"], false, "{relative}");
            assert_eq!(
                table["cells"].as_array().unwrap().len() as u64,
                table["cellCount"].as_u64().unwrap(),
                "every original cell, including blank layout cells, remains present: {relative}"
            );
            assert!(serde_json::to_vec(&result).unwrap().len()<30*1024,"full statement should stay below the 32KiB model projection threshold with room for URL metadata: {relative}");
            // A normal column-limited call must name the missing final period,
            // and a later column page must reach it with the same source hash.
            let page = read(
                &html,
                json!({"mode":"read","tableIndex":index,"rowOffset":revenue_row,"rowLimit":1,"columnOffset":20,"columnLimit":4,"expectedSourceHash":list["sourceHash"]}),
            );
            assert!(page["table"]["cells"]
                .as_array()
                .unwrap()
                .iter()
                .any(
                    |cell| cell["columnIndex"] == 22 && !cell["text"].as_str().unwrap().is_empty()
                ));
            println!(
                "{}",
                json!({"file":relative,"htmlBytes":html.len(),"sourceHash":list["sourceHash"],"tables":list["tableCount"],"tableIndex":index,"rows":rows,"columns":24,"cells":table["cellCount"],"listOutputBytes":serde_json::to_vec(&list).unwrap().len(),"captureOutputBytes":serde_json::to_vec(&result).unwrap().len(),"listMs":list_ms,"captureMs":capture_ms})
            );
        }
    }
}
