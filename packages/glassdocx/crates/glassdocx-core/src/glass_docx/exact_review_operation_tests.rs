use super::*;
use crate::glass_docx::{DocxCreateSpec, DocxNewParagraph};

fn body(xml: &str) -> DocxDocument {
    let doc = DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "seed".into(),
            style: None,
        }],
        ..Default::default()
    })
    .unwrap();
    let mut patches = PartPatches::new();
    patches.insert(
        MAIN_PART.into(),
        Some(
            format!("<w:document xmlns:w=\"{WML_NAMESPACE}\"><w:body>{xml}</w:body></w:document>")
                .into_bytes(),
        ),
    );
    DocxDocument::open(package::save_patched(doc.source_bytes(), &patches).unwrap()).unwrap()
}

fn tx(doc: &DocxDocument, edits: Vec<DocxOperation>) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        track_changes: false,
        author: None,
        date: None,
        edits,
    }
}

#[test]
fn exact_review_uses_descriptor_identity_and_preserves_same_id_author_sibling() {
    let doc = body("<w:p><w:ins w:id=\"1\" w:author=\"A\"><w:r><w:t>first</w:t></w:r></w:ins><w:ins w:id=\"1\" w:author=\"A\"><w:r><w:t>second</w:t></w:r></w:ins></w:p>");
    let identity = doc.descriptor().tracked_changes[0].identity.clone();
    assert_eq!(&identity.revision, doc.revision());
    let edit = DocxOperation::ResolveChange {
        identity,
        action: DocxReviewVerb::Accept,
    };
    let (edited, receipt) = doc.apply(&tx(&doc, vec![edit.clone()])).unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(receipt.steps[0].op, "resolve_change");
    assert_eq!(edited.descriptor().tracked_changes.len(), 1);
    assert_eq!(run_texts(&edited.descriptor().paragraphs[0]), "firstsecond");
    assert!(edited
        .apply(&tx(&edited, vec![edit.clone()]))
        .unwrap_err()
        .contains("different source revision"));
    let mut unguarded = tx(&doc, vec![edit]);
    unguarded.base_revision = None;
    assert!(doc
        .apply(&unguarded)
        .unwrap_err()
        .contains("require base_revision"));
}

#[test]
fn exact_review_refuses_nested_collateral_and_prior_mutation() {
    let doc = body("<w:p><w:ins w:id=\"1\"><w:r><w:t>first</w:t></w:r><w:del w:id=\"2\"><w:r><w:delText>second</w:delText></w:r></w:del></w:ins></w:p>");
    let identity = doc.descriptor().tracked_changes[0].identity.clone();
    let edit = DocxOperation::ResolveChange {
        identity: identity.clone(),
        action: DocxReviewVerb::Reject,
    };
    assert!(doc
        .apply(&tx(&doc, vec![edit]))
        .unwrap_err()
        .contains("also remove"));
    let edit = DocxOperation::ResolveChange {
        identity,
        action: DocxReviewVerb::Accept,
    };
    let transaction = tx(
        &doc,
        vec![
            DocxOperation::InsertParagraph {
                after: None,
                text: "later".into(),
                style: None,
            },
            edit,
        ],
    );
    assert!(doc
        .apply(&transaction)
        .unwrap_err()
        .contains("earlier edit"));
}

#[test]
fn real_review_corpus_exact_steps_reopen_without_erasing_other_revisions() {
    let doc =
        DocxDocument::open(include_bytes!("../../fixtures/docx/review.docx").to_vec()).unwrap();
    assert!(doc.descriptor().tracked_changes.len() > 10);
    let mut applied = 0;
    for change in &doc.descriptor().tracked_changes {
        for action in [DocxReviewVerb::Accept, DocxReviewVerb::Reject] {
            let transaction = tx(
                &doc,
                vec![DocxOperation::ResolveChange {
                    identity: change.identity.clone(),
                    action,
                }],
            );
            if let Ok((edited, receipt)) = doc.apply(&transaction) {
                assert!(
                    receipt.verification.passed,
                    "{}: {:?}",
                    change.description, receipt.verification.checks_failed
                );
                assert!(receipt.preservation.untouched_parts_byte_identical);
                assert_eq!(
                    edited.descriptor().tracked_changes.len() + 1,
                    doc.descriptor().tracked_changes.len()
                );
                applied += 1;
            }
        }
    }
    assert!(applied >= 20, "only {applied} exact reviews supported");
}

#[test]
fn thread_reply_resolve_reopen_and_leaf_delete_have_reopened_receipts() {
    let doc = DocxDocument::open(
        include_bytes!("../../fixtures/docx/native-word/comment-thread-roundtrip.docx").to_vec(),
    )
    .unwrap();
    let root = doc.descriptor().comments[0].id.clone();
    let (replied, receipt) = doc
        .apply(&tx(
            &doc,
            vec![DocxOperation::ReplyComment {
                parent_id: root.clone(),
                text: "Follow up".into(),
            }],
        ))
        .unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    let reply = replied
        .descriptor()
        .comments
        .iter()
        .find(|comment| comment.text == "Follow up")
        .unwrap();
    assert_eq!(reply.parent_id.as_deref(), Some(root.as_str()));
    let reply_id = reply.id.clone();
    let (resolved, receipt) = replied
        .apply(&tx(
            &replied,
            vec![DocxOperation::SetCommentResolved {
                comment_id: root.clone(),
                resolved: true,
            }],
        ))
        .unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(
        resolved
            .descriptor()
            .comments
            .iter()
            .find(|comment| comment.id == root)
            .unwrap()
            .done
    );
    let (reopened, receipt) = resolved
        .apply(&tx(
            &resolved,
            vec![DocxOperation::SetCommentResolved {
                comment_id: root.clone(),
                resolved: false,
            }],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    assert!(
        !reopened
            .descriptor()
            .comments
            .iter()
            .find(|comment| comment.id == root)
            .unwrap()
            .done
    );
    let (deleted, receipt) = reopened
        .apply(&tx(
            &reopened,
            vec![DocxOperation::DeleteComment {
                comment_id: reply_id.clone(),
            }],
        ))
        .unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(deleted
        .descriptor()
        .comments
        .iter()
        .all(|comment| comment.id != reply_id));
    assert!(deleted
        .descriptor()
        .comments
        .iter()
        .any(|comment| comment.id == root));
}
