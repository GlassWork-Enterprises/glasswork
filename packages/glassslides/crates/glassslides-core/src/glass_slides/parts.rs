//! Package structure for operations that add, remove or reorder parts:
//! every relationship in the package, content-type overrides, the
//! presentation's slide list and sections, and the names and ids a new part
//! takes. Readers and allocators only; operations splice the spans these
//! return so untouched bytes stay the source's own.
use super::xml::{self, Element};
use super::{Package, SlidesError, SlidesErrorKind};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

pub(super) const PRESENTATION: &str = "ppt/presentation.xml";
pub(super) const CONTENT_TYPES: &str = "[Content_Types].xml";
pub(super) const RELATIONSHIP_TYPES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE_RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub(super) const RELATIONSHIPS_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-package.relationships+xml";
pub(super) const XML_DECLARATION: &str =
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
/// The schema's lowest slide id (`ST_SlideId`); its highest is `i32::MAX`.
const FIRST_SLIDE_ID: u32 = 256;

/// One relationship as its rels part declares it.
pub(super) struct PackageRelationship {
    /// The part that owns the relationship; empty for the package root.
    pub source: String,
    pub id: String,
    /// The resolved target part; `None` for a target outside the package.
    pub target: Option<String>,
}

/// Every relationship every rels part in the package declares. A target
/// outside the package (`TargetMode="External"`, or an absolute URI such as
/// `https://…` that lacks that mode) has no target part. Any other target
/// that cannot be resolved (a `..` escape, a backslash, a fragment) refuses:
/// the caller could not tell whether it reaches a part being removed.
pub(super) fn all_relationships(
    package: &Package,
) -> Result<Vec<PackageRelationship>, SlidesError> {
    let mut result = Vec::new();
    for rels in package.part_names() {
        let Some(source) = relationship_source(rels) else {
            continue;
        };
        let root = xml::parse(package.xml(rels)?)?;
        for node in root.descendants("Relationship") {
            let id = node.attr("Id").unwrap_or_default();
            let target = node.attr("Target").ok_or_else(|| {
                SlidesError::new(
                    SlidesErrorKind::Malformed,
                    format!("{rels} has a relationship without a Target"),
                )
            })?;
            let target = if node.attr("TargetMode") == Some("External") || has_uri_scheme(target) {
                None
            } else {
                Some(xml::resolve_part(&source, target).map_err(|error| {
                    SlidesError::new(
                        SlidesErrorKind::RefusedEdit,
                        format!(
                            "{rels} relationship {id} has a target GlassSlides cannot resolve ({}); it cannot tell whether that link reaches a part this edit removes",
                            error.message
                        ),
                    )
                })?)
            };
            result.push(PackageRelationship {
                source: source.clone(),
                id: id.into(),
                target,
            });
        }
    }
    Ok(result)
}

/// Whether `target` starts with a URI scheme (RFC 3986: a letter, then
/// letters, digits, `+`, `-` or `.`, then `:` before any `/`). A relative
/// reference cannot, so such a target never names a part in this package.
pub(super) fn has_uri_scheme(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    let mut characters = scheme.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|next| next.is_ascii_alphanumeric() || matches!(next, '+' | '-' | '.'))
}

/// Every part a chain of internal relationships reaches from the package
/// root.
pub(super) fn reachable_parts(package: &Package) -> Result<BTreeSet<String>, SlidesError> {
    let mut targets: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for rel in all_relationships(package)? {
        if let Some(target) = rel.target {
            targets.entry(rel.source).or_default().push(target);
        }
    }
    let mut reached = BTreeSet::new();
    let mut pending = vec![String::new()];
    while let Some(source) = pending.pop() {
        for target in targets.get(&source).into_iter().flatten() {
            if reached.insert(target.clone()) {
                pending.push(target.clone());
            }
        }
    }
    Ok(reached)
}

/// The part a rels part describes: `a/_rels/b.xml.rels` is `a/b.xml`, and
/// `_rels/.rels` is the package root (`""`). `None` for any other part.
fn relationship_source(rels: &str) -> Option<String> {
    let (directory, file) = rels.rsplit_once('/')?;
    let file = file.strip_suffix(".rels")?;
    if directory == "_rels" {
        return Some(file.into());
    }
    let parent = directory.strip_suffix("/_rels")?;
    Some(format!("{parent}/{file}"))
}

/// `source` with each `(range, replacement)` applied. Ranges must not
/// overlap; an insertion (empty range) at a removal's start lands before
/// the removed text's former position.
pub(super) fn splice_all(source: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    let mut output = source.to_string();
    for (range, replacement) in edits {
        output.replace_range(range, &replacement);
    }
    output
}

/// `[Content_Types].xml` without the `Override` elements naming `parts`.
/// Part names compare ASCII case-insensitively, as OPC requires.
pub(super) fn without_overrides(
    package: &Package,
    parts: &BTreeSet<String>,
) -> Result<String, SlidesError> {
    let source = package.xml(CONTENT_TYPES)?;
    let root = xml::parse(source)?;
    let edits = root
        .children
        .iter()
        .filter(|node| node.name == "Override")
        .filter(|node| {
            node.attr("PartName").is_some_and(|name| {
                let name = name.trim_start_matches('/');
                parts.iter().any(|part| part.eq_ignore_ascii_case(name))
            })
        })
        .map(|node| (node.span.clone(), String::new()))
        .collect();
    Ok(splice_all(source, edits))
}

/// A rels part with `relationships` as `(kind, target)`, ids `rId1` on.
pub(super) fn relationships_xml(relationships: &[(&str, String)]) -> String {
    let nodes: String = relationships
        .iter()
        .enumerate()
        .map(|(index, (kind, target))| {
            format!(
                r#"<Relationship Id="rId{}" Type="{RELATIONSHIP_TYPES}/{kind}" Target="{}"/>"#,
                index + 1,
                xml::escape(target)
            )
        })
        .collect();
    format!(
        r#"{XML_DECLARATION}<Relationships xmlns="{PACKAGE_RELATIONSHIPS}">{nodes}</Relationships>"#
    )
}

/// Whether `[Content_Types].xml` still has an `Override` naming `part`.
pub(super) fn has_override(package: &Package, part: &str) -> Result<bool, SlidesError> {
    Ok(xml::parse(package.xml(CONTENT_TYPES)?)?
        .children
        .iter()
        .filter(|node| node.name == "Override")
        .any(|node| {
            node.attr("PartName")
                .is_some_and(|name| part.eq_ignore_ascii_case(name.trim_start_matches('/')))
        }))
}

/// The rels part `rels` without the relationships whose ids are `ids`.
pub(super) fn without_relationships(
    package: &Package,
    rels: &str,
    ids: &BTreeSet<String>,
) -> Result<String, SlidesError> {
    let source = package.xml(rels)?;
    let root = xml::parse(source)?;
    let edits = root
        .children
        .iter()
        .filter(|node| node.name == "Relationship")
        .filter(|node| node.attr("Id").is_some_and(|id| ids.contains(id)))
        .map(|node| (node.span.clone(), String::new()))
        .collect();
    Ok(splice_all(source, edits))
}

/// The presentation's `sldIdLst` entries in presentation order. Only this
/// list orders slides: a section list's `p14:sldId` entries share the local
/// name but not the meaning.
pub(super) fn slide_list(presentation: &Element) -> Vec<&Element> {
    presentation
        .child("sldIdLst")
        .map(|list| {
            list.children
                .iter()
                .filter(|node| node.name == "sldId")
                .collect()
        })
        .unwrap_or_default()
}

/// The `p14:sldId` entries of the presentation's sections, flattened in
/// section order; `None` when the presentation has no section list.
pub(super) fn section_slide_ids(presentation: &Element) -> Option<Vec<&Element>> {
    let sections = presentation
        .child("extLst")?
        .children
        .iter()
        .filter(|node| node.name == "ext")
        .find_map(|ext| ext.child("sectionLst"))?;
    Some(
        sections
            .children
            .iter()
            .filter(|node| node.name == "section")
            .filter_map(|section| section.child("sldIdLst"))
            .flat_map(|list| list.children.iter().filter(|node| node.name == "sldId"))
            .collect(),
    )
}

/// The `PartName` of every content-type `Override`, without its leading `/`.
pub(super) fn override_names(package: &Package) -> Result<Vec<String>, SlidesError> {
    Ok(xml::parse(package.xml(CONTENT_TYPES)?)?
        .children
        .iter()
        .filter(|node| node.name == "Override")
        .filter_map(|node| node.attr("PartName"))
        .map(|name| name.trim_start_matches('/').to_owned())
        .collect())
}

/// A name for a new XML part `{directory}/{stem}N.xml`; see
/// [`next_numbered_name`].
pub(super) fn next_part_name<'a>(
    taken: impl IntoIterator<Item = &'a str>,
    directory: &str,
    stem: &str,
) -> String {
    next_numbered_name(taken, directory, stem, "xml")
}

/// A name for a new part `{directory}/{stem}N.{extension}`: N is one past
/// the highest number any name in `taken` uses as `{directory}/{stem}N`
/// with any extension (so `image2.jpeg` and `image3.png` never share an N),
/// compared ASCII case-insensitively, with a rels part counting as the part
/// it describes. A name that does not parse as a number cannot equal the
/// one returned.
pub(super) fn next_numbered_name<'a>(
    taken: impl IntoIterator<Item = &'a str>,
    directory: &str,
    stem: &str,
    extension: &str,
) -> String {
    let prefix = format!("{directory}/{stem}").to_ascii_lowercase();
    let highest = taken
        .into_iter()
        .filter_map(|name| {
            let name = name.to_ascii_lowercase();
            let name = match name.rsplit_once("/_rels/") {
                Some((parent, file)) => format!("{parent}/{}", file.strip_suffix(".rels")?),
                None => name,
            };
            name.strip_prefix(&prefix)?
                .rsplit_once('.')?
                .0
                .parse::<u32>()
                .ok()
        })
        .max()
        .unwrap_or_default();
    format!("{directory}/{stem}{}.{extension}", u64::from(highest) + 1)
}

/// `rIdN` with N one past the highest `rIdN` the rels part `root` declares.
pub(super) fn next_relationship_id(root: &Element) -> String {
    let highest = root
        .children
        .iter()
        .filter(|node| node.name == "Relationship")
        .filter_map(|node| node.attr("Id")?.strip_prefix("rId")?.parse::<u32>().ok())
        .max()
        .unwrap_or_default();
    format!("rId{}", u64::from(highest) + 1)
}

/// One past the highest id in the slide list, and at least the schema's
/// lowest. Refuses when that passes the schema's highest, `i32::MAX`.
pub(super) fn next_slide_id(entries: &[&Element]) -> Result<u32, SlidesError> {
    let highest = entries
        .iter()
        .filter_map(|entry| entry.attr("id")?.parse::<u32>().ok())
        .max()
        .unwrap_or_default()
        .max(FIRST_SLIDE_ID - 1);
    let next = u64::from(highest) + 1;
    i32::try_from(next)
        .ok()
        .and_then(|next| u32::try_from(next).ok())
        .ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::RefusedEdit,
                "The presentation's slide ids have reached the schema's highest; no slide can be added",
            )
        })
}

/// The relationship `Target` that reaches part `to` from part `from`.
pub(super) fn relative_target(from: &str, to: &str) -> String {
    let from: Vec<&str> = from.split('/').collect();
    let to: Vec<&str> = to.split('/').collect();
    // Only directories are shared: the last component of each is a file.
    let from_directories = &from[..from.len() - 1];
    let to_directories = &to[..to.len() - 1];
    let shared = from_directories
        .iter()
        .zip(to_directories)
        .take_while(|(left, right)| left == right)
        .count();
    let mut target = "../".repeat(from_directories.len() - shared);
    target.push_str(&to[shared..].join("/"));
    target
}
