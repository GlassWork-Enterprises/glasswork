use glassdocx_core::{verify_transaction,DocxCreateSpec,DocxDocument,DocxNewParagraph,DocxOperation,DocxSession,DocxTransaction};
fn main()->Result<(),Box<dyn std::error::Error>>{
    let source=DocxDocument::create(&DocxCreateSpec{paragraphs:vec![DocxNewParagraph{text:"Original report".into(),style:None}],..Default::default()})?;
    let bytes=source.source_bytes().to_vec();
    let transaction=DocxTransaction{base_revision:Some(source.revision().clone()),track_changes:false,author:Some("Independent consumer".into()),date:None,edits:vec![DocxOperation::SetParagraphText{anchor:source.descriptor().paragraphs[0].anchor.clone(),text:"Verified report".into()}]};
    let mut session=DocxSession::new(source,Default::default())?;
    let receipt=session.apply(&transaction)?;
    verify_transaction(bytes.clone(),&transaction,session.document()?.source_bytes())?;
    let output=session.document()?.source_bytes().to_vec();
    let reopened=DocxDocument::open(output.clone())?;
    assert_eq!(reopened.descriptor().paragraphs[0].text,"Verified report");
    session.undo(&receipt.output_revision)?;assert_eq!(session.document()?.source_bytes(),bytes);
    session.redo(&receipt.base_revision)?;assert_eq!(session.document()?.source_bytes(),output);
    println!("Independent public-API create → inspect → edit → verify → undo → redo → reopen passed.");
    Ok(())
}
