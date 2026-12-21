//! `set_notes` and `replace_notes_text`, and the notes slide a slide without
//! notes gets.
//!
//! Part policy for new notes: a notes slide `ppt/notesSlides/notesSlideN.xml`
//! (numbered as `insertion.rs` numbers new parts) holding the notes master's
//! slide-image and body placeholders, a rels part naming the notes master
//! and the slide, a content-type override, and a `notesSlide` relationship
//! from the slide. A deck with no notes master first gets the creation
//! template's, byte for byte: `notesMasterN.xml` with its own `themeN.xml`,
//! both with overrides, a presentation relationship and a `notesMasterIdLst`
//! entry. Every other part stays byte-identical.
use super::insertion::{placeholder_shape, placeholder_type, NAMESPACES, NOTES_CONTENT_TYPE};
use super::patch::{sibling_name, ApplyContext};
use super::structure::refused;
use super::text::{rewrite_text_body, validate_text};
use super::text_replace::TextReplacement;
use super::{find_slide, OpOutcome};
use crate::glass_slides::create::TEMPLATE;
use crate::glass_slides::parts::{
    has_override, next_part_name, relationships_xml, relative_target, splice_all, PRESENTATION,
    XML_DECLARATION,
};
use crate::glass_slides::{
    notes_paragraphs, related_part, relationships, xml, Package, Slide, SlidesDocument,
    SlidesError, SlidesErrorKind, LIMITS,
};

const NOTES_MASTER_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesMaster+xml";
const THEME_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.theme+xml";

pub(super) fn set_notes(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    text: &str,
) -> Result<OpOutcome, SlidesError> {
    let slide = find_slide(current, part)?;
    validate_text(text)?;
    let Some(notes_part) = slide.notes_part.as_deref() else {
        if text.is_empty() {
            // A slide without notes already reads as empty notes.
            return Ok(OpOutcome::Skipped);
        }
        let notes = add_notes_slide(context, part, text)?;
        context.add_relationship(part, "notesSlide", &notes.part)?;
        context.add_overrides(&[(notes.part.clone(), NOTES_CONTENT_TYPE)])?;
        return Ok(OpOutcome::noted(
            part,
            Some(format!("created {}", notes.describe())),
        ));
    };
    let source = context.package.xml(notes_part)?.to_string();
    let root = xml::parse(&source)?;
    let body = rewritable_notes_body(&root).map_err(|reason| {
        SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            format!("{reason}; replace_notes_text edits their text in place"),
        )
    })?;
    if slide.notes == *text {
        // Identical value: a true no-op. Skipping the rewrite
        // keeps the part byte-identical so the
        // effective-change gate in `apply` fails verification
        // closed instead of shipping an empty edit.
        return Ok(OpOutcome::Skipped);
    }
    let replacement = rewrite_text_body(&source, body, text)?;
    context.splice(notes_part, &source, body.span.clone(), &replacement);
    Ok(OpOutcome::changed(part))
}

/// The slide reads the requested notes. A rewritten notes part keeps its
/// name; a created one is wired to the slide and a notes master.
pub(super) fn verify_set_notes(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    text: &str,
) -> Result<bool, SlidesError> {
    let slide = find_slide(document, part)?;
    if slide.notes != text {
        return Ok(false);
    }
    match (
        find_slide(current, part)?.notes_part.as_deref(),
        slide.notes_part.as_deref(),
    ) {
        (Some(before), Some(after)) => Ok(before == after),
        (None, Some(created)) => notes_wired(
            &Package::open(document.source_bytes(), LIMITS)?,
            current,
            slide,
            created,
        ),
        _ => Ok(false),
    }
}

/// Replace one match of `find` in the slide's notes, keeping runs, fields
/// and links (see `text_replace.rs`).
pub(super) fn replace_notes_text(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    replacement: &TextReplacement,
) -> Result<OpOutcome, SlidesError> {
    let slide = find_slide(current, part)?;
    replacement.validate()?;
    let notes_part = slide
        .notes_part
        .as_deref()
        .ok_or_else(|| refused("This slide has no speaker notes to search; set_notes adds them"))?;
    let source = context.package.xml(notes_part)?.to_string();
    let root = xml::parse(&source)?;
    let found = replacement.apply(notes_paragraphs(&root))?;
    if replacement.find == replacement.replace {
        return Ok(OpOutcome::Skipped);
    }
    context.replace(notes_part, splice_all(&source, found.edits));
    Ok(OpOutcome::noted(
        part,
        Some(format!(
            "replaced match {} of {} in {notes_part}",
            found.occurrence, found.count
        )),
    ))
}

/// The slide's notes read as before with the chosen match replaced, and the
/// notes part keeps every paragraph, run, field, line break and link.
pub(super) fn verify_replace_notes_text(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    replacement: &TextReplacement,
) -> Result<bool, SlidesError> {
    let before = find_slide(current, part)?;
    let after = find_slide(document, part)?;
    let Some(notes_part) = before.notes_part.as_deref() else {
        return Ok(false);
    };
    let Some(expected) = replacement.expected(&before.notes) else {
        return Ok(false);
    };
    if after.notes != expected || after.notes_part.as_deref() != Some(notes_part) {
        return Ok(false);
    }
    let structure = |document: &SlidesDocument| -> Result<Vec<usize>, SlidesError> {
        let package = Package::open(document.source_bytes(), LIMITS)?;
        let root = xml::parse(package.xml(notes_part)?)?;
        Ok(["p", "r", "fld", "br", "hlinkClick", "hlinkMouseOver"]
            .iter()
            .map(|name| root.descendants(name).count())
            .collect())
    };
    Ok(structure(document)? == structure(current)?)
}

/// Why `set_notes` cannot rewrite the notes part `root` as plain text, or
/// the notes body it rewrites. A line break refuses too: notes read it as
/// nothing, so a rewrite would join the words on either side.
pub(in crate::glass_slides) fn rewritable_notes_body(
    root: &xml::Element,
) -> Result<&xml::Element, &'static str> {
    let body = root
        .descendants("sp")
        .find(|node| node.first("ph").and_then(|node| node.attr("type")) == Some("body"))
        .and_then(|node| node.child("txBody"))
        .ok_or("Notes part has no body placeholder")?;
    if ["fld", "hlinkClick", "hlinkMouseOver", "br"]
        .iter()
        .any(|name| body.first(name).is_some())
    {
        return Err(
            "Notes containing fields, hyperlinks or line breaks cannot be rewritten as plain text",
        );
    }
    Ok(body)
}

/// Why `set_notes` cannot give a slide of this package its first notes;
/// `None` when it can. A deck without a notes master gets the template's,
/// unless its presentation already lists one it does not reach.
pub(in crate::glass_slides) fn notes_creation_refusal(package: &Package) -> Option<&'static str> {
    const UNREADABLE: &str =
        "The deck's notes master cannot be read, so GlassSlides cannot add speaker notes";
    match related_part(package, PRESENTATION, "/notesMaster") {
        Ok(Some(master)) => {
            let Some(root) = package.xml(&master).ok().and_then(|xml| xml::parse(xml).ok())
            else {
                return Some(UNREADABLE);
            };
            (!has_body_placeholder(&root)).then_some(
                "The deck's notes master has no notes body placeholder, so GlassSlides cannot add speaker notes",
            )
        }
        Ok(None) => package
            .xml(PRESENTATION)
            .ok()
            .and_then(|xml| xml::parse(xml).ok())
            .is_some_and(|root| root.child("notesMasterIdLst").is_some())
            .then_some(
                "The presentation lists a notes master its relationships do not reach, so GlassSlides cannot add speaker notes",
            ),
        Err(_) => Some(UNREADABLE),
    }
}

fn has_body_placeholder(master: &xml::Element) -> bool {
    master
        .first("spTree")
        .is_some_and(|tree| notes_placeholders(tree).any(|(_, ph)| placeholder_type(ph) == "body"))
}

/// The slide-image and body placeholder shapes of a notes master's shape
/// tree, as `(shape, ph)`.
fn notes_placeholders(tree: &xml::Element) -> impl Iterator<Item = (&xml::Element, &xml::Element)> {
    tree.children
        .iter()
        .filter(|node| node.name == "sp")
        .filter_map(|shape| {
            let placeholder = shape.child("nvSpPr")?.child("nvPr")?.child("ph")?;
            matches!(placeholder_type(placeholder), "sldImg" | "body")
                .then_some((shape, placeholder))
        })
}

/// A notes slide `add_notes_slide` wrote.
pub(super) struct NewNotes {
    pub part: String,
    /// The notes master and its theme, when the deck had no notes master.
    pub master: Option<(String, String)>,
}

impl NewNotes {
    pub fn describe(&self) -> String {
        match &self.master {
            Some((master, theme)) => format!(
                "notes part {} and the template's notes master as {master} with theme {theme}",
                self.part
            ),
            None => format!("notes part {}", self.part),
        }
    }
}

/// Write a notes slide for `slide_part` holding `text`, and its rels part,
/// from the deck's notes master, adding the creation template's when the
/// deck has none. The caller links the slide to it and gives it its
/// override.
pub(super) fn add_notes_slide(
    context: &mut ApplyContext,
    slide_part: &str,
    text: &str,
) -> Result<NewNotes, SlidesError> {
    let (master_part, master) = match related_part(&context.package, PRESENTATION, "/notesMaster")?
    {
        Some(master_part) => (master_part, None),
        None => {
            let (master_part, theme) = add_notes_master(context)?;
            (master_part.clone(), Some((master_part, theme)))
        }
    };
    let root = xml::parse(context.package.xml(&master_part)?)?;
    let taken = context.taken_names()?;
    let part = next_part_name(
        taken.iter().map(String::as_str),
        "ppt/notesSlides",
        "notesSlide",
    );
    context.replace(&part, notes_xml(&root, text)?);
    context.replace(
        &xml::relationship_part(&part),
        relationships_xml(&[
            ("notesMaster", relative_target(&part, &master_part)),
            ("slide", relative_target(&part, slide_part)),
        ]),
    );
    Ok(NewNotes { part, master })
}

/// Give the deck the creation template's notes master and its theme; returns
/// both part names. A presentation that already lists a notes master (one
/// its relationships do not reach) refuses.
fn add_notes_master(context: &mut ApplyContext) -> Result<(String, String), SlidesError> {
    let source = context.package.xml(PRESENTATION)?.to_string();
    let presentation = xml::parse(&source)?;
    if presentation.child("notesMasterIdLst").is_some() {
        return Err(refused(
            "The presentation lists a notes master its relationships do not reach, so GlassSlides cannot add speaker notes",
        ));
    }
    let malformed = || {
        SlidesError::new(
            SlidesErrorKind::Malformed,
            "The presentation lists no slide master to place a notes master after",
        )
    };
    let masters = presentation.child("sldMasterIdLst").ok_or_else(malformed)?;
    let reference = masters
        .children
        .iter()
        .filter(|node| node.name == "sldMasterId")
        .find_map(|node| node.attrs.keys().find(|key| key.ends_with(":id")))
        .ok_or_else(malformed)?;
    let template = Package::open(TEMPLATE, LIMITS)?;
    let internal = |what: &str| {
        SlidesError::new(
            SlidesErrorKind::Malformed,
            format!("The creation template has no {what}"),
        )
    };
    let template_master = related_part(&template, PRESENTATION, "/notesMaster")?
        .ok_or_else(|| internal("notes master"))?;
    let template_theme = related_part(&template, &template_master, "/theme")?
        .ok_or_else(|| internal("notes master theme"))?;
    let taken = context.taken_names()?;
    let names = || taken.iter().map(String::as_str);
    let master = next_part_name(names(), "ppt/notesMasters", "notesMaster");
    let theme = next_part_name(names(), "ppt/theme", "theme");
    context.replace(&master, template.xml(&template_master)?.to_owned());
    context.replace(&theme, template.xml(&template_theme)?.to_owned());
    context.replace(
        &xml::relationship_part(&master),
        relationships_xml(&[("theme", relative_target(&master, &theme))]),
    );
    let id = context.add_relationship(PRESENTATION, "notesMaster", &master)?;
    // The schema puts the notes master list right after the slide masters'.
    let list = sibling_name(&masters.qualified, "notesMasterIdLst");
    let entry = format!(
        r#"<{list}><{} {reference}="{id}"/></{list}>"#,
        sibling_name(&masters.qualified, "notesMasterId")
    );
    let at = masters.span.end;
    context.replace(PRESENTATION, splice_all(&source, vec![(at..at, entry)]));
    context.add_overrides(&[
        (master.clone(), NOTES_MASTER_CONTENT_TYPE),
        (theme.clone(), THEME_CONTENT_TYPE),
    ])?;
    Ok((master, theme))
}

/// A notes slide with the notes master's slide-image and body placeholders,
/// `text` in the body.
fn notes_xml(master: &xml::Element, text: &str) -> Result<String, SlidesError> {
    let placeholders: Vec<_> = master
        .first("spTree")
        .map(|tree| notes_placeholders(tree).collect())
        .unwrap_or_default();
    if !placeholders
        .iter()
        .any(|(_, placeholder)| placeholder_type(placeholder) == "body")
    {
        return Err(refused(
            "The deck's notes master has no notes body placeholder, so GlassSlides cannot add speaker notes",
        ));
    }
    let shapes: String = placeholders
        .iter()
        .enumerate()
        .map(|(index, (shape, placeholder))| {
            let body = (placeholder_type(placeholder) == "body").then_some(text);
            placeholder_shape(index + 2, shape, placeholder, body)
        })
        .collect();
    Ok(format!(
        r#"{XML_DECLARATION}<p:notes {NAMESPACES}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:notes>"#
    ))
}

/// The notes part `notes` of `slide` is wired as a notes slide: it has its
/// content-type override, links back to the slide, and links to the notes
/// master the presentation reaches, which has its own override. When
/// `current` reached no notes master, the edit added this one, so the
/// presentation's `notesMasterIdLst` must also list it under its
/// relationship id. A notes master already in the deck may be unlisted, as
/// in decks python-pptx writes.
pub(super) fn notes_wired(
    package: &Package,
    current: &SlidesDocument,
    slide: &Slide,
    notes: &str,
) -> Result<bool, SlidesError> {
    let Some(master) = related_part(package, PRESENTATION, "/notesMaster")? else {
        return Ok(false);
    };
    let added = related_part(
        &Package::open(current.source_bytes(), LIMITS)?,
        PRESENTATION,
        "/notesMaster",
    )?
    .is_none();
    Ok(has_override(package, notes)?
        && has_override(package, &master)?
        && related_part(package, notes, "/slide")?.as_deref() == Some(slide.part.as_str())
        && related_part(package, notes, "/notesMaster")?.as_deref() == Some(master.as_str())
        && (!added || notes_master_listed(package, &master)?))
}

/// The presentation's `notesMasterIdLst` names a relationship to `master`.
fn notes_master_listed(package: &Package, master: &str) -> Result<bool, SlidesError> {
    let mut ids = Vec::new();
    for (id, relationship) in relationships(package, PRESENTATION)? {
        if !relationship.external
            && relationship.kind.ends_with("/notesMaster")
            && xml::resolve_part(PRESENTATION, &relationship.target)? == master
        {
            ids.push(id);
        }
    }
    let presentation = xml::parse(package.xml(PRESENTATION)?)?;
    Ok(presentation.child("notesMasterIdLst").is_some_and(|list| {
        list.children
            .iter()
            .filter(|entry| entry.name == "notesMasterId")
            .flat_map(|entry| &entry.attrs)
            .any(|(key, value)| key.ends_with(":id") && ids.contains(value))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_slides::notes_tests::{linked_notes, without_notes};
    use crate::glass_slides::{SlidesOperation, SlidesTransaction};
    use crate::opc_package::{save_patched, PartPatches};

    const SLIDE_1: &str = "ppt/slides/slide1.xml";

    fn applied(current: &SlidesDocument, operation: SlidesOperation) -> SlidesDocument {
        let transaction = SlidesTransaction {
            base_revision: current.revision().clone(),
            actor: None,
            edits: vec![operation],
        };
        current.apply(&transaction).unwrap().0
    }

    /// `document` with `part`'s XML rewritten by replacing `find` once.
    fn tampered(
        document: &SlidesDocument,
        part: &str,
        find: &str,
        replace: &str,
    ) -> SlidesDocument {
        let package = Package::open(document.source_bytes(), LIMITS).unwrap();
        let xml = package.xml(part).unwrap();
        assert_eq!(xml.matches(find).count(), 1, "{find} in {part}");
        let patches = PartPatches::from([(
            part.to_owned(),
            Some(xml.replace(find, replace).into_bytes()),
        )]);
        SlidesDocument::open(save_patched(document.source_bytes(), &patches).unwrap()).unwrap()
    }

    #[test]
    fn created_notes_wired_wrong_fail_verification() {
        let current = SlidesDocument::open(without_notes()).unwrap();
        let written = applied(
            &current,
            SlidesOperation::SetNotes {
                part: SLIDE_1.into(),
                text: "Notes".into(),
            },
        );
        let verify = |document: &SlidesDocument| {
            verify_set_notes(document, &current, SLIDE_1, "Notes").unwrap()
        };
        assert!(verify(&written));
        let notes_rels = "ppt/notesSlides/_rels/notesSlide1.xml.rels";
        let presentation = Package::open(written.source_bytes(), LIMITS)
            .unwrap()
            .xml(PRESENTATION)
            .unwrap()
            .to_owned();
        let listed = &presentation[presentation.find("<p:notesMasterIdLst>").unwrap()
            ..presentation.find("</p:notesMasterIdLst>").unwrap() + "</p:notesMasterIdLst>".len()];
        let id = &listed[listed.find("r:id=\"").unwrap() + 6..];
        let id = &id[..id.find('"').unwrap()];
        for candidate in [
            // The added notes master is missing from notesMasterIdLst.
            tampered(&written, PRESENTATION, listed, ""),
            // notesMasterIdLst names another relationship.
            tampered(
                &written,
                PRESENTATION,
                &format!("<p:notesMasterId r:id=\"{id}\"/>"),
                r#"<p:notesMasterId r:id="rId99"/>"#,
            ),
            // The notes slide has no content-type override.
            tampered(
                &written,
                "[Content_Types].xml",
                r#"<Override PartName="/ppt/notesSlides/notesSlide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml"/>"#,
                "",
            ),
            // The new notes master has no content-type override.
            tampered(
                &written,
                "[Content_Types].xml",
                r#"<Override PartName="/ppt/notesMasters/notesMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.notesMaster+xml"/>"#,
                "",
            ),
            // The notes link back to another slide.
            tampered(
                &written,
                notes_rels,
                "../slides/slide1.xml",
                "../slides/slide2.xml",
            ),
            // The notes use a master the presentation does not reach.
            tampered(
                &written,
                "ppt/_rels/presentation.xml.rels",
                r#"Target="notesMasters/notesMaster1.xml""#,
                r#"Target="notesMasters/notesMaster9.xml""#,
            ),
            // The text differs from the request.
            tampered(
                &written,
                "ppt/notesSlides/notesSlide1.xml",
                "<a:t>Notes</a:t>",
                "<a:t>Note</a:t>",
            ),
        ] {
            assert!(!verify(&candidate));
        }
    }

    #[test]
    fn a_replacement_that_drops_a_link_or_field_fails_verification() {
        let current = SlidesDocument::open(linked_notes()).unwrap();
        let replacement = TextReplacement {
            find: "the source",
            replace: "the filing",
            occurrence: Some(1),
        };
        let written = applied(
            &current,
            SlidesOperation::ReplaceNotesText {
                part: SLIDE_1.into(),
                find: replacement.find.into(),
                replace: replacement.replace.into(),
                occurrence: replacement.occurrence,
            },
        );
        let verify = |document: &SlidesDocument| {
            verify_replace_notes_text(document, &current, SLIDE_1, &replacement).unwrap()
        };
        assert!(verify(&written));
        let notes = "ppt/notesSlides/notesSlide1.xml";
        for candidate in [
            // Same text, but the link is gone.
            tampered(
                &written,
                notes,
                r#"<a:rPr lang="en-US"><a:hlinkClick r:id="rId3"/></a:rPr><a:t>the filing"#,
                r#"<a:rPr lang="en-US"/><a:t>the filing"#,
            ),
            // Same text, but the field became a plain run.
            tampered(
                &written,
                notes,
                r#"<a:fld id="{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}" type="slidenum"><a:rPr lang="en-US"/><a:t>1</a:t></a:fld>"#,
                r#"<a:r><a:rPr lang="en-US"/><a:t>1</a:t></a:r>"#,
            ),
            // The second match was replaced instead of the first.
            tampered(
                &tampered(&written, notes, "the filing", "the source"),
                notes,
                "Check the source",
                "Check the filing",
            ),
        ] {
            assert!(!verify(&candidate));
        }
    }
}
