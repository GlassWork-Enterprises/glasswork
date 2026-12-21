//! An independent consumer of glassslides-core's public API: create, inspect,
//! edit, verify, undo, redo and reopen, with no GlassWork code involved.
use glassslides_core::{
    verify_slides_transaction, SlidesCreateSlide, SlidesDocument, SlidesOperation, SlidesSession,
    SlidesTransaction,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Original title".into(),
        bullets: vec!["First point".into()],
        notes: vec!["Speaker note".into()],
    }])?;
    let title = source.descriptor().slides[0]
        .shapes
        .iter()
        // Placeholders are labelled `type:idx`.
        .find(|shape| {
            let kind = shape
                .placeholder
                .as_deref()
                .and_then(|label| label.split(':').next());
            matches!(kind, Some("title" | "ctrTitle"))
        })
        .ok_or("the created slide has no title placeholder")?
        .anchor
        .clone();
    let base = source.source_bytes().to_vec();
    let transaction = SlidesTransaction {
        base_revision: source.revision().clone(),
        actor: Some("Independent consumer".into()),
        edits: vec![SlidesOperation::SetText {
            anchor: title.clone(),
            text: "Verified title".into(),
        }],
    };

    let mut session = SlidesSession::new(source, Default::default())?;
    let receipt = session.apply(&transaction)?;
    assert!(receipt.verification.passed);
    let output = session.document()?.source_bytes().to_vec();
    let replay = verify_slides_transaction(base.clone(), &transaction, &output)?;
    assert!(
        replay.verification.passed,
        "the replayed edit did not verify"
    );

    session.undo(&receipt.output_revision)?;
    assert!(
        session.document()?.source_bytes() == base,
        "undo did not restore the base bytes"
    );
    session.redo(&receipt.base_revision)?;
    assert!(
        session.document()?.source_bytes() == output,
        "redo did not restore the edited bytes"
    );

    let reopened = SlidesDocument::open(output)?;
    let text = reopened.descriptor().slides[0]
        .shapes
        .iter()
        .find(|shape| shape.anchor == title)
        .ok_or("the title anchor did not survive the save")?
        .text();
    assert_eq!(text, "Verified title");
    println!(
        "Independent public-API create → inspect → edit → verify → undo → redo → reopen passed."
    );
    Ok(())
}
