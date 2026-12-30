//! Records the canonical slides tool traces every adapter replays: this
//! crate's conformance test, GlassWork's host adapter, the CLI's commands
//! and its MCP server. One workflow per operation family, run against the
//! fixture decks through an in-memory host. From `packages/glassslides`:
//!
//! ```sh
//! cargo run --locked -p glassslides-agent --example record_tool_traces -- \
//!     crates/glassslides-agent/tests/fixtures/slides_tool_traces \
//!     ../../apps/desktop/src-tauri/fixtures/slides_tool_traces
//! ```
//!
//! writes `<family>.json` into every directory named. Never edit a trace by
//! hand: replay compares every recorded result, and a lock keeps the
//! GlassWork copy byte-identical to this crate's.
use glassslides_agent::*;
use glassslides_core::{EditSessionError, SlidesRevision};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

/// A 1x1 red PNG, the only picture the traces place.
const PIXEL_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0, 3, 1,
    1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
const REPORT: &str = "report.pptx";
const SLIDE1: &str = "ppt/slides/slide1.xml";
const SLIDE2: &str = "ppt/slides/slide2.xml";

/// Sources by reference, which is the fixture's file name; outputs only at
/// the destination a save names, so every host publishes the same name.
#[derive(Default)]
struct TraceHost {
    sources: BTreeMap<String, Vec<u8>>,
    assets: BTreeMap<String, Vec<u8>>,
    outputs: BTreeMap<String, Vec<u8>>,
    traces: Vec<SlidesToolTrace>,
}

impl SlidesToolHost for TraceHost {
    fn authorize(&mut self, _intent: &SlidesToolIntent) -> Result<(), String> {
        Ok(())
    }
    fn resolve_source(&mut self, reference: &str) -> Result<Vec<u8>, String> {
        self.sources
            .get(reference)
            .cloned()
            .ok_or_else(|| format!("No fixture {reference}"))
    }
    fn resolve_asset(&mut self, reference: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let bytes = self.assets.get(reference).ok_or("Unknown asset")?;
        if bytes.len() > max_bytes {
            return Err("Asset exceeds its allowance".into());
        }
        Ok(bytes.clone())
    }
    fn write_output(
        &mut self,
        intent: &SlidesToolIntent,
        bytes: &[u8],
    ) -> Result<SlidesOutputRef, String> {
        let reference = intent
            .destination
            .clone()
            .ok_or("A trace save names its destination")?;
        if self
            .outputs
            .insert(reference.clone(), bytes.to_vec())
            .is_some()
        {
            return Err(format!("{reference} already exists"));
        }
        Ok(SlidesOutputRef {
            reference,
            revision: SlidesRevision::of(bytes),
        })
    }
    fn record_trace(&mut self, trace: &SlidesToolTrace) -> Result<(), String> {
        self.traces.push(trace.clone());
        Ok(())
    }
}

/// An open handle at its current revision.
struct Deck {
    pptx_id: Value,
    revision: Value,
}

impl Deck {
    fn at(&self) -> Value {
        json!({"pptx_id": self.pptx_id, "revision": self.revision})
    }
}

struct Workflow {
    family: &'static str,
    description: &'static str,
    sources: Vec<&'static str>,
    server: SlidesToolServer<TraceHost>,
}

impl Workflow {
    fn new(family: &'static str, description: &'static str, sources: &[&'static str]) -> Self {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../glassslides-core/fixtures/slides");
        let mut host = TraceHost::default();
        for name in sources {
            host.sources.insert(
                name.to_string(),
                std::fs::read(fixtures.join(name)).unwrap(),
            );
        }
        host.assets.insert("pixel.png".into(), PIXEL_PNG.to_vec());
        Self {
            family,
            description,
            sources: sources.to_vec(),
            server: SlidesToolServer::with_session_id(
                host,
                SlidesToolLimits::default(),
                format!("glassslides-trace-{family}"),
            ),
        }
    }

    fn call(&mut self, tool: &str, request: Value) -> Value {
        self.server
            .call(tool, request)
            .unwrap_or_else(|failure| panic!("{} {tool}: {}", self.family, failure.message))
    }

    fn refuse(&mut self, tool: &str, request: Value) -> EditSessionError {
        match self.server.call(tool, request) {
            Ok(result) => panic!("{} {tool} succeeded: {result}", self.family),
            Err(failure) => failure,
        }
    }

    fn open(&mut self, request: Value) -> Deck {
        let opened = self.call("open_pptx", request);
        Deck {
            pptx_id: opened["pptx_id"].clone(),
            revision: opened["revision"].clone(),
        }
    }

    fn inspect(&mut self, deck: &Deck, query: Value) -> Value {
        let mut request = deck.at();
        request["query"] = query;
        self.call("inspect_pptx", request)
    }

    fn apply(&mut self, deck: &mut Deck, edits: Value) -> Value {
        let applied = self.call(
            "apply_pptx_edits",
            json!({"pptx_id": deck.pptx_id,
                   "transaction": {"base_revision": deck.revision, "edits": edits}}),
        );
        assert_eq!(applied["receipt"]["verification"]["passed"], true);
        deck.revision = applied["revision"].clone();
        applied
    }

    fn verify_and_save(&mut self, deck: &Deck, destination: &str) {
        let verified = self.call("verify_pptx_edits", deck.at());
        assert_eq!(verified["semantic_verified"], true);
        let mut request = deck.at();
        request["destination"] = json!(destination);
        self.call("save_pptx", request);
    }

    fn write(self, directories: &[String]) {
        let host = self.server.host();
        let assets: BTreeMap<&str, &[u8]> = BTreeMap::from([("pixel.png", PIXEL_PNG)]);
        let file = json!({
            "family": self.family,
            "description": self.description,
            "session_id": self.server.session_id(),
            "sources": self.sources,
            "assets": assets,
            "traces": host.traces,
        });
        let mut text = serde_json::to_string_pretty(&file).unwrap();
        text.push('\n');
        for directory in directories {
            let path = Path::new(directory).join(format!("{}.json", self.family));
            std::fs::write(&path, &text).unwrap_or_else(|error| panic!("{path:?}: {error}"));
        }
    }
}

fn anchor(part: &str, shape_id: &str) -> Value {
    json!({"part": part, "shape_id": shape_id})
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Value {
    json!({"x": x, "y": y, "width": width, "height": height, "rotation": 0.0})
}

fn text() -> Workflow {
    let mut flow = Workflow::new(
        "text",
        "Text runs: set_text, set_font_size and set_text_format; deck, paged slides, shapes and find inspections; a verify with no edit; a stale apply refused.",
        &[REPORT],
    );
    let mut deck = flow.open(json!({"source": REPORT}));
    let opened = deck.at();
    flow.call("verify_pptx_edits", deck.at());
    flow.inspect(&deck, json!({"kind": "deck"}));
    let mut page = deck.at();
    page["query"] = json!({"kind": "slides"});
    page["limit"] = json!(1);
    let first = flow.call("inspect_pptx", page.clone());
    page["cursor"] = first["next_cursor"].clone();
    flow.call("inspect_pptx", page);
    flow.inspect(&deck, json!({"kind": "shapes", "slide_part": SLIDE1}));
    flow.apply(
        &mut deck,
        json!([
            {"op": "set_text", "anchor": anchor(SLIDE1, "2"), "text": "Quarterly results, replayed"},
            {"op": "set_font_size", "anchor": anchor(SLIDE1, "3"), "font_size": 24.5},
            {"op": "set_text_format", "anchor": anchor(SLIDE1, "3"), "bold": true,
             "color": "#1F4E79", "alignment": "center"},
        ]),
    );
    flow.refuse(
        "apply_pptx_edits",
        json!({"pptx_id": opened["pptx_id"], "transaction": {"base_revision": opened["revision"],
               "edits": [{"op": "set_text", "anchor": anchor(SLIDE1, "2"), "text": "Stale"}]}}),
    );
    flow.inspect(&deck, json!({"kind": "find", "text": "replayed"}));
    flow.verify_and_save(&deck, "text.pptx");
    flow
}

fn objects() -> Workflow {
    let mut flow = Workflow::new(
        "objects",
        "Object geometry, stacking and deletion: set_geometry, set_z_order and delete_shape; the unmappable inspection.",
        &[REPORT],
    );
    let mut deck = flow.open(json!({"source": REPORT}));
    flow.apply(
        &mut deck,
        json!([
            {"op": "set_geometry", "anchor": anchor(SLIDE1, "4"), "rect": rect(400.0, 200.0, 180.0, 60.0)},
            {"op": "set_z_order", "anchor": anchor(SLIDE1, "4"), "position": "back"},
            {"op": "delete_shape", "anchor": anchor(SLIDE1, "5")},
        ]),
    );
    flow.inspect(&deck, json!({"kind": "shapes", "slide_part": SLIDE1}));
    flow.inspect(&deck, json!({"kind": "unmappable"}));
    flow.verify_and_save(&deck, "objects.pptx");
    flow
}

fn notes() -> Workflow {
    let mut flow = Workflow::new(
        "notes",
        "Speaker notes: set_notes and replace_notes_text; every slide's and one slide's notes inspection.",
        &[REPORT],
    );
    let mut deck = flow.open(json!({"source": REPORT}));
    flow.inspect(&deck, json!({"kind": "notes"}));
    flow.apply(
        &mut deck,
        json!([
            {"op": "set_notes", "part": SLIDE2, "text": "Replayed note for the table slide"},
            {"op": "replace_notes_text", "part": SLIDE1, "find": "speaker note",
             "replace": "presenter note"},
        ]),
    );
    flow.inspect(&deck, json!({"kind": "notes", "slide_part": SLIDE1}));
    flow.verify_and_save(&deck, "notes.pptx");
    flow
}

fn layout() -> Workflow {
    let mut flow = Workflow::new(
        "layout",
        "A created deck: open_pptx create, then set_layout and reset_placeholders; the layouts inspection.",
        &[],
    );
    let mut deck = flow.open(json!({"create": {"slides": [
        {"title": "Plan", "bullets": ["One", "Two"], "notes": ["Say it"]},
        {"title": "Next steps"},
    ]}}));
    let layouts = flow.inspect(&deck, json!({"kind": "layouts"}));
    let two_content = layouts["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|layout| layout["name"] == "Two Content")
        .expect("the template has a Two Content layout")["part"]
        .clone();
    flow.apply(
        &mut deck,
        json!([{"op": "set_layout", "part": SLIDE1, "layout_part": two_content}]),
    );
    flow.apply(
        &mut deck,
        json!([{"op": "reset_placeholders", "part": SLIDE1}]),
    );
    flow.verify_and_save(&deck, "layout.pptx");
    flow
}

fn structure() -> Workflow {
    let mut flow = Workflow::new(
        "structure",
        "Slide structure: insert_slide, duplicate_slide, move_slide and delete_slide.",
        &[REPORT],
    );
    let mut deck = flow.open(json!({"source": REPORT}));
    flow.apply(
        &mut deck,
        json!([
            {"op": "insert_slide", "layout_part": "ppt/slideLayouts/slideLayout6.xml",
             "after": SLIDE1, "title": "Appendix", "notes": "Inserted by replay"},
            {"op": "duplicate_slide", "part": SLIDE1, "after": SLIDE2},
        ]),
    );
    flow.apply(
        &mut deck,
        json!([
            {"op": "move_slide", "part": SLIDE2},
            {"op": "delete_slide", "part": SLIDE1},
        ]),
    );
    flow.inspect(&deck, json!({"kind": "slides"}));
    flow.verify_and_save(&deck, "structure.pptx");
    flow
}

fn authoring() -> Workflow {
    let mut flow = Workflow::new(
        "authoring",
        "New objects: insert_text_box and insert_shape, then a host picture (insert_image_from_asset) and inline picture bytes (insert_image), which pptx_edit does not express.",
        &[REPORT],
    );
    let mut deck = flow.open(json!({"source": REPORT}));
    flow.apply(
        &mut deck,
        json!([
            {"op": "insert_text_box", "part": SLIDE2, "rect": rect(420.0, 90.0, 240.0, 40.0),
             "text": "Added by replay", "font_size": 14.0},
            {"op": "insert_shape", "part": SLIDE2, "rect": rect(420.0, 150.0, 120.0, 60.0),
             "geometry": "ellipse", "fill": "#2E7D32", "text": "Go"},
        ]),
    );
    flow.apply(
        &mut deck,
        json!([{"op": "insert_image_from_asset", "part": SLIDE2,
                "rect": rect(560.0, 150.0, 40.0, 40.0), "source_ref": "pixel.png",
                "alt_text": "A red pixel from the host"}]),
    );
    flow.apply(
        &mut deck,
        json!([{"op": "insert_image", "part": SLIDE2, "rect": rect(610.0, 150.0, 40.0, 40.0),
                "image": {"bytes": PIXEL_PNG, "alt_text": "A red pixel sent inline"}}]),
    );
    flow.inspect(&deck, json!({"kind": "shapes", "slide_part": SLIDE2}));
    flow.verify_and_save(&deck, "authoring.pptx");
    flow
}

fn tables() -> Workflow {
    let mut flow = Workflow::new(
        "tables",
        "Create and inspect a table, edit a cell and insert a row and column.",
        &[REPORT],
    );
    let mut deck = flow.open(json!({"source": REPORT}));
    let inserted = flow.apply(
        &mut deck,
        json!([{"op": "insert_table", "part": SLIDE2, "rect": rect(420.0, 86.4, 260.0, 100.0),
                "rows": [["Region", "Revenue"], ["North", "120"], ["South", "98"]],
                "header": true}]),
    );
    let table = inserted["receipt"]["created_shapes"][0].clone();
    flow.inspect(&deck, json!({"kind": "table", "anchor": table}));
    flow.apply(
        &mut deck,
        json!([{"op": "set_table_cell_text", "anchor": table, "row": 1, "column": 1,
                "text": "135"}]),
    );
    flow.apply(
        &mut deck,
        json!([{"op": "insert_table_row", "anchor": table, "row": 1},
               {"op": "insert_table_column", "anchor": table, "column": 1}]),
    );
    flow.verify_and_save(&deck, "tables.pptx");
    flow
}

fn charts() -> Workflow {
    let mut flow = Workflow::new(
        "charts",
        "Shape-drawn charts: insert_chart and update_chart_data; the render inspection without a PNG.",
        &[REPORT],
    );
    let mut deck = flow.open(json!({"source": REPORT}));
    let inserted = flow.apply(
        &mut deck,
        json!([{"op": "insert_chart", "part": SLIDE2, "rect": rect(420.0, 150.0, 260.0, 200.0),
                "chart": {"kind": "column", "title": "Revenue",
                          "categories": ["North", "South"],
                          "series": [{"name": "FY25", "values": [120.5, 98.0]}],
                          "number_format": "$#,##0"}}]),
    );
    let chart = inserted["receipt"]["created_shapes"][0].clone();
    flow.apply(
        &mut deck,
        json!([{"op": "update_chart_data", "anchor": chart,
                "chart": {"kind": "bar", "title": "Revenue",
                          "categories": ["North", "South", "West"],
                          "series": [{"name": "FY25", "values": [120.5, 98.0, 61.25]},
                                     {"name": "FY26", "values": [131.0, 104.0, 70.0]}],
                          "number_format": "$#,##0"}}]),
    );
    flow.inspect(&deck, json!({"kind": "shapes", "slide_part": SLIDE2}));
    flow.inspect(&deck, json!({"kind": "render", "slide_part": SLIDE2}));
    flow.verify_and_save(&deck, "charts.pptx");
    flow
}

fn assertions() -> Workflow {
    let mut flow = Workflow::new(
        "assertions",
        "Deck assertions: add_assertion and remove_assertion.",
        &[REPORT],
    );
    let mut deck = flow.open(json!({"source": REPORT}));
    flow.apply(
        &mut deck,
        json!([
            {"op": "add_assertion", "assertion": {"id": "callout-fits",
             "scope": {"kind": "shapes", "anchors": [anchor(SLIDE1, "4")]},
             "predicate": {"kind": "text_fits"}}},
            {"op": "add_assertion", "assertion": {"id": "every-slide-titled",
             "scope": {"kind": "deck"}, "predicate": {"kind": "has_title"}}},
        ]),
    );
    flow.apply(
        &mut deck,
        json!([{"op": "remove_assertion", "id": "callout-fits"}]),
    );
    flow.inspect(&deck, json!({"kind": "deck"}));
    flow.verify_and_save(&deck, "assertions.pptx");
    flow
}

fn main() {
    let directories: Vec<String> = std::env::args().skip(1).collect();
    if directories.is_empty() {
        eprintln!("Usage: record_tool_traces DIRECTORY...");
        std::process::exit(2);
    }
    for workflow in [
        text(),
        objects(),
        notes(),
        layout(),
        structure(),
        authoring(),
        tables(),
        charts(),
        assertions(),
    ] {
        workflow.write(&directories);
    }
}
