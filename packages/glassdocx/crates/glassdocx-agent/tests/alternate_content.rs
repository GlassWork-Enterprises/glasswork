//! A text box Word saved twice (DrawingML choice, VML fallback) is found
//! once through `inspect_docx` find, in the copy edits address.
use glassdocx_agent::*;
use serde_json::json;

struct Host(Vec<u8>);

impl DocxToolHost for Host {
    fn authorize(&mut self, _: &DocxToolIntent) -> Result<(), String> {
        Ok(())
    }

    fn resolve_source(&mut self, _: &str) -> Result<Vec<u8>, String> {
        Ok(self.0.clone())
    }

    fn write_output(&mut self, _: &DocxToolIntent, _: &[u8]) -> Result<DocxOutputRef, String> {
        Err("this test publishes nothing".into())
    }

    fn record_trace(&mut self, _: &DocxToolTrace) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn find_reports_a_text_box_saved_twice_once() {
    let source =
        include_bytes!("../../glassdocx-core/fixtures/docx/alternatecontent-textbox.docx").to_vec();
    let mut server = DocxToolServer::new(Host(source), Default::default());
    let opened = server
        .call("open_docx", json!({"source": "box.docx"}))
        .unwrap();
    let found = server
        .call(
            "inspect_docx",
            json!({"docx_id": opened["docx_id"], "revision": opened["revision"],
                "query": {"kind": "find", "text": "margins held"}}),
        )
        .unwrap();
    assert_eq!(found["total"], 1);
    assert_eq!(found["items"][0]["paragraph_ordinal"], 3);
    // Both copies stay listed, labelled, at their stable ordinals.
    let listed = server
        .call(
            "inspect_docx",
            json!({"docx_id": opened["docx_id"], "revision": opened["revision"],
                "query": {"kind": "paragraphs"}}),
        )
        .unwrap();
    assert_eq!(listed["total"], 11);
    assert_eq!(
        listed["items"][7]["alternate"],
        json!({"branch": "fallback", "twin_ordinal": 3})
    );
}
