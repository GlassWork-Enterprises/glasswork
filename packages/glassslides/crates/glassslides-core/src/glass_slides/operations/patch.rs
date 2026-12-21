//! The in-progress package a transaction patches, and the XML splicing
//! helpers every operation shares.
use crate::glass_slides::parts::{
    next_relationship_id, override_names, relationships_xml, relative_target, CONTENT_TYPES,
    RELATIONSHIPS_CONTENT_TYPE, RELATIONSHIP_TYPES,
};
use crate::glass_slides::{xml, Package, SlidesError, SlidesErrorKind, LIMITS};
use crate::opc_package::{self, PartPatches};
use std::collections::{BTreeMap, BTreeSet};

/// The source package, its in-progress copy, and the parts rewritten so far
/// with the source bytes each had (`None` for a part the source lacked).
pub(super) struct ApplyContext<'a> {
    source: &'a [u8],
    pub(super) package: Package,
    changed: BTreeMap<String, Option<Vec<u8>>>,
}

impl<'a> ApplyContext<'a> {
    pub(super) fn open(source: &'a [u8]) -> Result<Self, SlidesError> {
        Ok(Self {
            source,
            package: Package::open(source, LIMITS)?,
            changed: BTreeMap::new(),
        })
    }

    /// Record `part` as changed, keeping its source bytes the first time.
    /// Every part the package holds unchanged still has its source bytes.
    fn touch(&mut self, part: &str) {
        if !self.changed.contains_key(part) {
            let original = self.package.part(part).map(<[u8]>::to_vec);
            self.changed.insert(part.into(), original);
        }
    }

    /// Replace `range` of `source` (the current XML of `part`) and record
    /// the part as changed.
    pub(super) fn splice(
        &mut self,
        part: &str,
        source: &str,
        range: std::ops::Range<usize>,
        replacement: &str,
    ) {
        let mut output = source.to_string();
        output.replace_range(range, replacement);
        self.touch(part);
        self.package.set_part(part, output.into_bytes());
    }

    /// Replace the whole XML of `part` and record it as changed.
    pub(super) fn replace(&mut self, part: &str, xml: String) {
        self.touch(part);
        self.package.set_part(part, xml.into_bytes());
    }

    /// Add the new binary part `part` (a picture) and record it as changed.
    pub(super) fn add_part(&mut self, part: &str, bytes: Vec<u8>) {
        self.touch(part);
        self.package.set_part(part, bytes);
    }

    /// Make `[Content_Types].xml` give the new part `part` the type
    /// `content_type`: nothing when a `Default` for its extension already
    /// does, a `Default` when none covers the extension, and an `Override`
    /// for the part when a `Default` names another type.
    pub(super) fn cover_content_type(
        &mut self,
        part: &str,
        content_type: &str,
    ) -> Result<(), SlidesError> {
        let extension = part.rsplit_once('.').map(|(_, extension)| extension);
        let source = self.package.xml(CONTENT_TYPES)?.to_string();
        let root = xml::parse(&source)?;
        let default = root.children.iter().find(|node| {
            node.name == "Default"
                && node
                    .attr("Extension")
                    .zip(extension)
                    .is_some_and(|(declared, wanted)| declared.eq_ignore_ascii_case(wanted))
        });
        match (default, extension) {
            (Some(node), _) => {
                if node
                    .attr("ContentType")
                    .is_some_and(|declared| declared.eq_ignore_ascii_case(content_type))
                {
                    return Ok(());
                }
                self.add_overrides(&[(part.to_owned(), content_type)])
            }
            (None, Some(extension)) => {
                let added = format!(
                    r#"<{} Extension="{}" ContentType="{content_type}"/>"#,
                    sibling_name(&root.qualified, "Default"),
                    xml::escape(extension)
                );
                self.replace(CONTENT_TYPES, with_last_child(&source, &root, &added));
                Ok(())
            }
            (None, None) => self.add_overrides(&[(part.to_owned(), content_type)]),
        }
    }

    /// Remove `parts` from the in-progress package. Later operations in the
    /// transaction see the package without them.
    pub(super) fn remove_parts(&mut self, parts: &BTreeSet<String>) -> Result<(), SlidesError> {
        for part in parts {
            self.touch(part);
        }
        let mut patches = self.patches();
        for part in parts {
            patches.insert(part.clone(), None);
        }
        let bytes = opc_package::save_patched(self.source, &patches).map_err(SlidesError::from)?;
        self.package = Package::open(&bytes, LIMITS)?;
        Ok(())
    }

    /// Every name a new part must not take: the package's parts, its
    /// content-type overrides, and parts this transaction already wrote or
    /// removed, so no name is reused within one transaction.
    pub(super) fn taken_names(&self) -> Result<Vec<String>, SlidesError> {
        let mut names: Vec<String> = self.package.part_names().map(str::to_owned).collect();
        names.extend(override_names(&self.package)?);
        names.extend(self.changed_parts().map(str::to_owned));
        Ok(names)
    }

    /// Add a `kind` relationship from `owner` to the part `target`, with the
    /// next free `rIdN`, to the end of `owner`'s rels part (created when it
    /// has none). Returns the relationship id.
    pub(super) fn add_relationship(
        &mut self,
        owner: &str,
        kind: &str,
        target: &str,
    ) -> Result<String, SlidesError> {
        let rels_part = xml::relationship_part(owner);
        let created = !self.package.has_part(&rels_part);
        let source = if created {
            relationships_xml(&[])
        } else {
            self.package.xml(&rels_part)?.to_string()
        };
        let root = xml::parse(&source)?;
        let id = next_relationship_id(&root);
        let relationship = format!(
            r#"<{} Id="{id}" Type="{RELATIONSHIP_TYPES}/{kind}" Target="{}"/>"#,
            sibling_name(&root.qualified, "Relationship"),
            xml::escape(&relative_target(owner, target))
        );
        self.replace(&rels_part, with_last_child(&source, &root, &relationship));
        if created {
            // A new rels part needs the rels `Default` content type.
            self.add_overrides(&[])?;
        }
        Ok(id)
    }

    /// Add an `Override` to `[Content_Types].xml` for each `(part, content
    /// type)`, and the rels `Default` when it has none.
    pub(super) fn add_overrides(
        &mut self,
        overrides: &[(String, &str)],
    ) -> Result<(), SlidesError> {
        let source = self.package.xml(CONTENT_TYPES)?.to_string();
        let root = xml::parse(&source)?;
        let covers_rels = root.children.iter().any(|node| {
            node.name == "Default"
                && node
                    .attr("Extension")
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("rels"))
        });
        let mut added = String::new();
        if !covers_rels {
            added.push_str(&format!(
                r#"<{} Extension="rels" ContentType="{RELATIONSHIPS_CONTENT_TYPE}"/>"#,
                sibling_name(&root.qualified, "Default")
            ));
        }
        for (part, content_type) in overrides {
            added.push_str(&format!(
                r#"<{} PartName="/{}" ContentType="{content_type}"/>"#,
                sibling_name(&root.qualified, "Override"),
                xml::escape(part)
            ));
        }
        if !added.is_empty() {
            self.replace(CONTENT_TYPES, with_last_child(&source, &root, &added));
        }
        Ok(())
    }

    /// `part`'s bytes in the source package; `None` when the source lacked
    /// it.
    pub(super) fn source_part(&self, part: &str) -> Option<&[u8]> {
        match self.changed.get(part) {
            Some(original) => original.as_deref(),
            None => self.package.part(part),
        }
    }

    /// Every part the transaction has written, added or removed so far.
    pub(super) fn changed_parts(&self) -> impl Iterator<Item = &str> {
        self.changed.keys().map(String::as_str)
    }

    /// Changed parts with their current bytes; `None` for a removed part.
    pub(super) fn patches(&self) -> PartPatches {
        self.changed
            .keys()
            .map(|part| (part.clone(), self.package.part(part).map(<[u8]>::to_vec)))
            .collect()
    }

    /// The changed parts whose bytes differ from the source's: patches that
    /// net out to a part's source bytes (or remove a part the source lacked)
    /// are dropped, so they are neither saved nor counted as a change.
    pub(super) fn effective_patches(&self) -> PartPatches {
        self.patches()
            .into_iter()
            .filter(|(part, bytes)| self.changed.get(part) != Some(bytes))
            .collect()
    }

    /// The source with every change so far saved into it.
    pub(super) fn patched_bytes(&self) -> Result<Vec<u8>, SlidesError> {
        if self.changed.is_empty() {
            Ok(self.source.to_vec())
        } else {
            opc_package::save_patched(self.source, &self.patches()).map_err(SlidesError::from)
        }
    }
}

pub(super) fn shape_node<'a>(
    root: &'a xml::Element,
    id: &str,
) -> Result<&'a xml::Element, SlidesError> {
    root.first("spTree")
        .and_then(|tree| {
            tree.children
                .iter()
                .find(|node| node.first("cNvPr").and_then(|node| node.attr("id")) == Some(id))
        })
        .ok_or_else(|| {
            SlidesError::new(SlidesErrorKind::StaleAnchor, "Slide shape anchor is stale")
        })
}

pub(super) fn sibling_name(qualified: &str, local: &str) -> String {
    qualified
        .rsplit_once(':')
        .map(|(prefix, _)| format!("{prefix}:{local}"))
        .unwrap_or_else(|| local.into())
}

pub(super) fn attributes(values: &BTreeMap<String, String>) -> String {
    values
        .iter()
        .map(|(name, value)| format!(" {name}=\"{}\"", xml::escape(value)))
        .collect()
}

/// The byte length of `raw`'s start tag, where `raw` is one element; all of
/// `raw` when the element is self-closing.
pub(super) fn start_tag_len(raw: &str) -> Result<usize, SlidesError> {
    let mut reader = quick_xml::Reader::from_str(raw);
    match reader.read_event() {
        Ok(quick_xml::events::Event::Start(_) | quick_xml::events::Event::Empty(_)) => {
            Ok(reader.buffer_position() as usize)
        }
        Ok(_) => Err(SlidesError::new(
            SlidesErrorKind::Malformed,
            "Expected an element",
        )),
        Err(error) => Err(SlidesError::new(
            SlidesErrorKind::Malformed,
            error.to_string(),
        )),
    }
}

/// `node`'s start tag with `updates` set among its attributes, as a
/// replacement of that tag alone (the whole element when it is
/// self-closing). Namespace declarations and every other attribute stay.
pub(super) fn rewrite_start_tag(
    source: &str,
    node: &xml::Element,
    updates: &[(&str, String)],
) -> Result<(std::ops::Range<usize>, String), SlidesError> {
    let raw = &source[node.span.clone()];
    let end = start_tag_len(raw)?;
    let mut attrs = node.attrs.clone();
    for (name, value) in updates {
        attrs.insert((*name).into(), value.clone());
    }
    let close = if end == raw.len() { "/>" } else { ">" };
    Ok((
        node.span.start..node.span.start + end,
        format!("<{}{}{close}", node.qualified, attributes(&attrs)),
    ))
}

/// Change only attributes, retaining namespace declarations and the complete
/// original element interior (including extension nodes unknown to this core).
pub(super) fn rewrite_attributes(
    source: &str,
    node: &xml::Element,
    updates: &[(&str, String)],
) -> Result<String, SlidesError> {
    let (tag, start) = rewrite_start_tag(source, node, updates)?;
    Ok(format!("{start}{}", &source[tag.end..node.span.end]))
}

/// `node` with `child` inserted as its first child. The tag and its
/// attributes are kept byte for byte; a self-closing tag gains a closing tag.
pub(super) fn with_first_child(
    source: &str,
    node: &xml::Element,
    child: &str,
) -> Result<String, SlidesError> {
    let raw = &source[node.span.clone()];
    let tag_end = start_tag_len(raw)?;
    Ok(if tag_end == raw.len() {
        format!(
            "{}>{child}</{}>",
            raw.trim_end_matches("/>"),
            node.qualified
        )
    } else {
        format!("{}{child}{}", &raw[..tag_end], &raw[tag_end..])
    })
}

/// `child` appended as the last child of `node`, as a replacement: an
/// insertion before its end tag, or the whole of a self-closing element,
/// which gains a closing tag. The tag and every existing child are kept
/// byte for byte.
pub(super) fn last_child(
    source: &str,
    node: &xml::Element,
    child: &str,
) -> (std::ops::Range<usize>, String) {
    let raw = &source[node.span.clone()];
    // Only a self-closing element ends in "/>"; any other ends in its end tag.
    if raw.ends_with("/>") {
        (
            node.span.clone(),
            format!(
                "{}>{child}</{}>",
                raw.trim_end_matches("/>"),
                node.qualified
            ),
        )
    } else {
        let at = node.span.start + raw.rfind("</").unwrap_or(raw.len());
        (at..at, child.to_owned())
    }
}

/// `source` with `child` appended as the last child of `node`.
pub(super) fn with_last_child(source: &str, node: &xml::Element, child: &str) -> String {
    let (range, value) = last_child(source, node, child);
    let mut output = source.to_string();
    output.replace_range(range, &value);
    output
}

pub(super) const DRAWINGML: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

/// The prefix DrawingML has inside `target`, a descendant of `root`: a
/// prefix (or the default namespace, `""`) bound to it on `target` or an
/// ancestor and not rebound nearer. `None` when nothing in scope binds it.
pub(super) fn drawingml_prefix(root: &xml::Element, target: &xml::Element) -> Option<String> {
    namespace_scope(root, target)?
        .into_iter()
        .find(|(_, uri)| *uri == DRAWINGML)
        .map(|(prefix, _)| prefix)
}

/// Whether `prefix` is bound to `uri` on `target`, a descendant of `root`.
pub(super) fn binds(root: &xml::Element, target: &xml::Element, prefix: &str, uri: &str) -> bool {
    namespace_scope(root, target).is_some_and(|scope| scope.get(prefix) == Some(&uri))
}

/// The namespaces in scope on `target`, a descendant of `root`, by prefix
/// (`""` for the default namespace), the nearest binding winning. `None`
/// when `target` is not in `root`.
fn namespace_scope<'a>(
    root: &'a xml::Element,
    target: &xml::Element,
) -> Option<BTreeMap<String, &'a str>> {
    let mut scope = BTreeMap::new();
    let mut node = root;
    loop {
        for (key, uri) in &node.attrs {
            if key == "xmlns" {
                scope.insert(String::new(), uri.as_str());
            } else if let Some(prefix) = key.strip_prefix("xmlns:") {
                scope.insert(prefix.to_owned(), uri.as_str());
            }
        }
        if std::ptr::eq(node, target) {
            break;
        }
        node = node.children.iter().find(|child| {
            child.span.start <= target.span.start && target.span.end <= child.span.end
        })?;
    }
    Some(scope)
}
