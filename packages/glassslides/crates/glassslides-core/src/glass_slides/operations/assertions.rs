//! `add_assertion` and `remove_assertion`: the deck's stored assertions
//! (see `assertions`), rewritten as one list in the presentation's tags
//! part.
//!
//! A deck whose presentation names a tags part keeps it: the list's tag is
//! rewritten in place, or appended beside the part's other tags. Such a
//! part another relationship also names refuses, since rewriting it would
//! change what that part's other owner reads. A deck without one gets a
//! new `ppt/tags/tagN.xml`, a content-type override, a presentation
//! relationship, and a `p:custDataLst` naming it, placed where the schema
//! puts it (before `kinsoku`, `defaultTextStyle`, `modifyVerifier` and
//! `extLst`). No slide changes. Removing the last assertion leaves the tag
//! holding an empty list.
use super::patch::{last_child, rewrite_start_tag, sibling_name, ApplyContext};
use super::{find_slide, OpOutcome};
use crate::glass_slides::assertions::{
    self, assertions_tag, check, check_list, tags_part, SlidesAssertion, SlidesAssertionScope,
    ASSERTIONS_TAG,
};
use crate::glass_slides::charts::{PRESENTATIONML, TAGS_CONTENT_TYPE};
use crate::glass_slides::limits::MAX_ASSERTION_DATA_BYTES;
use crate::glass_slides::parts::{
    all_relationships, next_part_name, PRESENTATION, RELATIONSHIP_TYPES, XML_DECLARATION,
};
use crate::glass_slides::{
    relationships, xml, Package, SlidesDocument, SlidesError, SlidesErrorKind, LIMITS,
};

fn refused(message: impl Into<String>) -> SlidesError {
    SlidesError::new(SlidesErrorKind::RefusedEdit, message)
}

/// Children of `p:presentation` the schema places after `p:custDataLst`.
const AFTER_CUSTOMER_DATA: [&str; 4] = ["kinsoku", "defaultTextStyle", "modifyVerifier", "extLst"];

pub(super) fn add_assertion(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    assertion: &SlidesAssertion,
) -> Result<OpOutcome, SlidesError> {
    check(assertion).map_err(refused)?;
    // The scope names what the deck holds now; what later leaves it is a
    // stale subject instead.
    match &assertion.scope {
        SlidesAssertionScope::Deck {} => {}
        SlidesAssertionScope::Slides { parts } => {
            for part in parts {
                find_slide(current, part)?;
            }
        }
        SlidesAssertionScope::Shapes { anchors } => {
            for anchor in anchors {
                current.shape(anchor)?;
            }
        }
    }
    let mut list = stored(&context.package)?;
    if list.iter().any(|stored| stored.id == assertion.id) {
        return Err(refused(format!(
            "The deck already has an assertion '{}'; remove it first or choose another id",
            assertion.id
        )));
    }
    list.push(assertion.clone());
    check_list(&list).map_err(refused)?;
    let part = write(context, &list)?;
    Ok(OpOutcome::deck(format!(
        "added assertion '{}' ({}), stored in {part}",
        assertion.id,
        assertion.predicate.label()
    )))
}

pub(super) fn remove_assertion(
    context: &mut ApplyContext,
    id: &str,
) -> Result<OpOutcome, SlidesError> {
    let mut list = stored(&context.package)?;
    let before = list.len();
    list.retain(|stored| stored.id != id);
    if list.len() == before {
        return Err(refused(format!(
            "The deck has no assertion '{id}' in this revision"
        )));
    }
    let part = write(context, &list)?;
    Ok(OpOutcome::deck(format!(
        "removed assertion '{id}' from {part}"
    )))
}

/// The assertions the package stores; a list that cannot be read refuses,
/// since writing over it would lose it.
fn stored(package: &Package) -> Result<Vec<SlidesAssertion>, SlidesError> {
    let presentation = xml::parse(package.xml(PRESENTATION)?)?;
    let rels = relationships(package, PRESENTATION)?;
    let Some((part, _)) = tags_part(&presentation, &rels) else {
        return Ok(Vec::new());
    };
    let Some(bytes) = package.part(&part) else {
        return Err(refused(format!(
            "The presentation names the tags part {part}, which the package lacks"
        )));
    };
    match assertions::read_part(&part, bytes) {
        None => Ok(Vec::new()),
        Some(Ok(list)) => Ok(list),
        Some(Err(reason)) => Err(refused(format!(
            "The deck's stored assertions cannot be read ({reason}), so they cannot be changed"
        ))),
    }
}

/// Store `list` as the deck's assertions; returns the tags part holding it.
fn write(context: &mut ApplyContext, list: &[SlidesAssertion]) -> Result<String, SlidesError> {
    let json = assertions::tag_value(list);
    let source = context.package.xml(PRESENTATION)?.to_string();
    let root = xml::parse(&source)?;
    let rels = relationships(&context.package, PRESENTATION)?;
    let part = match tags_part(&root, &rels) {
        Some((part, _)) => {
            rewrite_tags_part(context, &part, &json)?;
            part
        }
        None => add_tags_part(context, &source, &root, &json)?,
    };
    let size = context.package.part(&part).map_or(0, <[u8]>::len);
    if size > MAX_ASSERTION_DATA_BYTES {
        return Err(refused(format!(
            "The deck's assertions would make {part} {size} bytes, over {} KiB; remove an assertion or name fewer slides or objects",
            MAX_ASSERTION_DATA_BYTES / 1024
        )));
    }
    Ok(part)
}

/// Set the assertions tag of the existing tags part `part` to `json`,
/// adding the tag when the part lacks it.
fn rewrite_tags_part(
    context: &mut ApplyContext,
    part: &str,
    json: &str,
) -> Result<(), SlidesError> {
    let references = all_relationships(&context.package)?
        .iter()
        .filter(|relationship| relationship.target.as_deref() == Some(part))
        .count();
    if references != 1 {
        return Err(refused(format!(
            "The presentation's tags part {part} is shared with another part, so the deck's assertions cannot be stored in it"
        )));
    }
    let source = context
        .package
        .part(part)
        .ok_or_else(|| {
            refused(format!(
                "The presentation names the tags part {part}, which the package lacks"
            ))
        })
        .and_then(|bytes| {
            std::str::from_utf8(bytes)
                .map(str::to_owned)
                .map_err(|_| refused(format!("The tags part {part} is not UTF-8")))
        })?;
    let root = xml::parse(&source)?;
    if root.name != "tagLst" {
        return Err(refused(format!("The tags part {part} is not a tag list")));
    }
    let (range, replacement) = match assertions_tag(&root) {
        Some(tag) => rewrite_start_tag(&source, tag, &[("val", json.to_owned())])?,
        None => last_child(
            &source,
            &root,
            &format!(
                r#"<{} name="{ASSERTIONS_TAG}" val="{}"/>"#,
                sibling_name(&root.qualified, "tag"),
                xml::escape(json)
            ),
        ),
    };
    context.splice(part, &source, range, &replacement);
    Ok(())
}

/// Give the presentation a new tags part holding `json`, named from its
/// customer data list; returns the part.
fn add_tags_part(
    context: &mut ApplyContext,
    source: &str,
    root: &xml::Element,
    json: &str,
) -> Result<String, SlidesError> {
    let taken = context.taken_names()?;
    let part = next_part_name(taken.iter().map(String::as_str), "ppt/tags", "tag");
    context.add_part(
        &part,
        format!(
            r#"{XML_DECLARATION}<p:tagLst xmlns:p="{PRESENTATIONML}"><p:tag name="{ASSERTIONS_TAG}" val="{}"/></p:tagLst>"#,
            xml::escape(json)
        )
        .into_bytes(),
    );
    context.add_overrides(&[(part.clone(), TAGS_CONTENT_TYPE)])?;
    let relationship = context.add_relationship(PRESENTATION, "tags", &part)?;
    // The reader matches `r:id` by name, so the reference always spells it
    // `r:`, declaring it where the presentation binds `r` to something else.
    let declaration = if root.attr("xmlns:r") == Some(RELATIONSHIP_TYPES) {
        String::new()
    } else {
        format!(r#" xmlns:r="{RELATIONSHIP_TYPES}""#)
    };
    let tags = format!(
        r#"<{}{declaration} r:id="{relationship}"/>"#,
        sibling_name(&root.qualified, "tags")
    );
    let (range, replacement) = match root.child("custDataLst") {
        // A customer data list names one tags part at most; one it names
        // that does not resolve to a tags part cannot take a second.
        Some(list) if list.child("tags").is_some() => {
            return Err(refused(
                "The presentation's customer data list names a tags part the package does not hold, so the deck's assertions cannot be stored",
            ))
        }
        Some(list) => last_child(source, list, &tags),
        None => {
            let list = sibling_name(&root.qualified, "custDataLst");
            let element = format!("<{list}>{tags}</{list}>");
            match root
                .children
                .iter()
                .find(|child| AFTER_CUSTOMER_DATA.contains(&child.name.as_str()))
            {
                Some(next) => (next.span.start..next.span.start, element),
                None => last_child(source, root, &element),
            }
        }
    };
    context.splice(PRESENTATION, source, range, &replacement);
    Ok(part)
}

/// The reopened deck stores exactly `expected`, readable, and its slides
/// and their order are the deck's before.
fn verify_stored(
    document: &SlidesDocument,
    current: &SlidesDocument,
    expected: &[SlidesAssertion],
) -> Result<bool, SlidesError> {
    let package = Package::open(document.source_bytes(), LIMITS)?;
    Ok(stored(&package)? == expected
        && document.descriptor.assertions == expected
        && document.descriptor.slides == current.descriptor.slides)
}

pub(super) fn verify_add_assertion(
    document: &SlidesDocument,
    current: &SlidesDocument,
    assertion: &SlidesAssertion,
) -> Result<bool, SlidesError> {
    let mut expected = current.descriptor.assertions.clone();
    expected.push(assertion.clone());
    verify_stored(document, current, &expected)
}

pub(super) fn verify_remove_assertion(
    document: &SlidesDocument,
    current: &SlidesDocument,
    id: &str,
) -> Result<bool, SlidesError> {
    let mut expected = current.descriptor.assertions.clone();
    expected.retain(|stored| stored.id != id);
    verify_stored(document, current, &expected)
}
