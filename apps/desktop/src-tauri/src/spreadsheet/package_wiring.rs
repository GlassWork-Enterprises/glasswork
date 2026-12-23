//! A package's wiring parts, read and edited by expanded name.
//!
//! `[Content_Types].xml` and the relationship parts say which part is the
//! workbook and what every other part is. A writer may bind their namespace
//! to a prefix (`<ct:Types xmlns:ct="…">`) as freely as it may the
//! SpreadsheetML one, so an entry is found by (namespace, local name) and a
//! new one is written with the prefix its root carries. Nothing here
//! replaces a part: an edit adds or removes entries and leaves every other
//! byte as written, and a part that is not what its name says is refused.
//!
//! [`verify_workbook_package`] is the last look at a staged export before
//! it replaces the user's file: the package must still say where its
//! workbook is, in the terms another reader uses to find it.

use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::NsReader;

const CONTENT_TYPES_NAMESPACE: &str =
    "http://schemas.openxmlformats.org/package/2006/content-types";
const RELATIONSHIPS_NAMESPACE: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships";
/// The relationship from the package root to its main part, transitional
/// and Strict.
const OFFICE_DOCUMENT_TYPES: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
    "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument",
];
/// The namespaces a workbook's `r:id` attribute may be in.
const DOCUMENT_RELATIONSHIP_NAMESPACES: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    "http://purl.oclc.org/ooxml/officeDocument/relationships",
];
/// What a spreadsheet's main part may be typed as: workbook, template and
/// add-in, with and without macros.
const WORKBOOK_CONTENT_TYPES: [&str; 5] = [
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
    "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml",
    "application/vnd.ms-excel.template.macroEnabled.main+xml",
    "application/vnd.ms-excel.addin.macroEnabled.main+xml",
];

pub(crate) const CONTENT_TYPES_PART: &str = "[Content_Types].xml";
pub(crate) const PACKAGE_RELATIONSHIPS_PART: &str = "_rels/.rels";

/// Which wiring part a text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wiring {
    /// `[Content_Types].xml`: `<Default>` and `<Override>` under `<Types>`.
    ContentTypes,
    /// A `.rels` part: `<Relationship>` under `<Relationships>`.
    Relationships,
}

impl Wiring {
    fn root(self) -> &'static str {
        match self {
            Wiring::ContentTypes => "Types",
            Wiring::Relationships => "Relationships",
        }
    }

    fn namespace(self) -> &'static str {
        match self {
            Wiring::ContentTypes => CONTENT_TYPES_NAMESPACE,
            Wiring::Relationships => RELATIONSHIPS_NAMESPACE,
        }
    }
}

/// One entry of a wiring part: a `<Default>`, an `<Override>` or a
/// `<Relationship>` in the part's namespace.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub local: String,
    attrs: Vec<(String, String)>,
    /// The whole element in the part's text.
    range: Range<usize>,
}

impl Entry {
    /// An unprefixed attribute's value, unescaped.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Whether this is the `<Override>` of `part` (`xl/workbook.xml`). Part
    /// names compare without regard to ASCII case.
    pub fn overrides(&self, part: &str) -> bool {
        self.local == "Override"
            && self
                .attr("PartName")
                .and_then(|name| name.strip_prefix('/'))
                .is_some_and(|name| name.eq_ignore_ascii_case(part))
    }
}

struct Parsed {
    /// What the root writes before its name: `ct:`, or nothing.
    prefix: String,
    entries: Vec<Entry>,
    root_open: Range<usize>,
    /// The root's end tag; `None` when it is self-closing.
    root_close: Option<Range<usize>>,
}

fn parse(xml: &str, wiring: Wiring) -> Result<Parsed, String> {
    let (root, namespace) = (wiring.root(), wiring.namespace());
    let refused = |problem: &str| format!("the part is not a <{root}> of {namespace}: {problem}");
    // The reader's positions do not count a leading byte-order mark.
    let body = xml.strip_prefix('\u{FEFF}').unwrap_or(xml);
    let bom = xml.len() - body.len();
    let mut reader = NsReader::from_str(body);
    let position = |reader: &NsReader<&[u8]>| -> Result<usize, String> {
        usize::try_from(reader.buffer_position())
            .map(|at| bom + at)
            .map_err(|_| "the part is too large to address".to_string())
    };
    let mut parsed: Option<Parsed> = None;
    let mut level = 0usize;
    // An entry written as a start and end tag, until its end.
    let mut open_entry: Option<Entry> = None;
    loop {
        let start = position(&reader)?;
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| refused(&error.to_string()))?;
        let own = matches!(&resolved, ResolveResult::Bound(bound) if bound.as_ref() == namespace.as_bytes());
        let end = position(&reader)?;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                let empty = matches!(event, Event::Empty(_));
                let local = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
                match level {
                    0 => {
                        if parsed.is_some() {
                            return Err(refused("it has more than one root element"));
                        }
                        if !own || local != root {
                            return Err(refused(&format!(
                                "its root is <{}>",
                                String::from_utf8_lossy(element.name().as_ref())
                            )));
                        }
                        let prefix = match element.name().prefix() {
                            Some(prefix) => {
                                format!("{}:", String::from_utf8_lossy(prefix.as_ref()))
                            }
                            None => String::new(),
                        };
                        parsed = Some(Parsed {
                            prefix,
                            entries: Vec::new(),
                            root_open: start..end,
                            root_close: None,
                        });
                    }
                    1 if own => {
                        let mut attrs = Vec::new();
                        for attribute in element.attributes() {
                            let attribute =
                                attribute.map_err(|error| refused(&error.to_string()))?;
                            let value = crate::ooxml::unescaped_value(&attribute, reader.decoder())
                                .map_err(|error| refused(&error.to_string()))?;
                            attrs.push((
                                String::from_utf8_lossy(attribute.key.as_ref()).into_owned(),
                                value,
                            ));
                        }
                        if empty {
                            if let Some(parsed) = parsed.as_mut() {
                                parsed.entries.push(Entry {
                                    local,
                                    attrs,
                                    range: start..end,
                                });
                            }
                        } else {
                            open_entry = Some(Entry {
                                local,
                                attrs,
                                range: start..start,
                            });
                        }
                    }
                    _ => {}
                }
                if !empty {
                    level += 1;
                }
            }
            Event::End(_) => {
                level = level.saturating_sub(1);
                match (level, parsed.as_mut()) {
                    (1, Some(parsed)) => {
                        if let Some(mut entry) = open_entry.take() {
                            entry.range.end = end;
                            parsed.entries.push(entry);
                        }
                    }
                    (0, Some(parsed)) => parsed.root_close = Some(start..end),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let parsed = parsed.ok_or_else(|| refused("it has no root element"))?;
    if level != 0 {
        return Err(refused("an element is not closed"));
    }
    Ok(parsed)
}

/// The part's entries, in document order.
pub(crate) fn entries(xml: &str, wiring: Wiring) -> Result<Vec<Entry>, String> {
    Ok(parse(xml, wiring)?.entries)
}

/// Register a replacement XML part. Some XLSX producers declare workbook-main
/// as the default type of *all* XML. Calc 26.8 re-saves an opaque XML part
/// with that default even when its own Override says application/xml. Spell
/// out the old effective types before giving XML a generic default.
pub(super) fn register_xml_part(
    xml: &str,
    part: &str,
    package_parts: impl FnOnce() -> Result<Vec<String>, String>,
) -> Result<String, String> {
    use std::fmt::Write;

    let parsed = parse(xml, Wiring::ContentTypes)?;
    let prefix = &parsed.prefix;
    let mut revised = xml.to_owned();
    let mut xml_defaults = parsed.entries.iter().filter(|entry| {
        entry.local == "Default"
            && entry
                .attr("Extension")
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
    });
    let workbook_default = xml_defaults.next().and_then(|entry| {
        let mime = entry.attr("ContentType")?;
        WORKBOOK_CONTENT_TYPES
            .contains(&mime)
            .then_some((entry, mime))
    });
    if xml_defaults.next().is_some() {
        return Err("multiple default content types for XML parts".to_string());
    }
    if let Some((default, mime)) = workbook_default {
        let overridden: HashSet<_> = parsed
            .entries
            .iter()
            .filter(|entry| entry.local == "Override")
            .filter_map(|entry| entry.attr("PartName")?.strip_prefix('/'))
            .map(str::to_ascii_lowercase)
            .collect();
        let mut declaration =
            format!(r#"<{prefix}Default Extension="xml" ContentType="application/xml"/>"#);
        for name in package_parts()? {
            if name.eq_ignore_ascii_case(CONTENT_TYPES_PART)
                || name.eq_ignore_ascii_case(part)
                || !name
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("xml"))
                || overridden.contains(&name.to_ascii_lowercase())
            {
                continue;
            }
            let name = quick_xml::escape::escape(&name);
            write!(
                declaration,
                r#"<{prefix}Override PartName="/{name}" ContentType="{mime}"/>"#
            )
            .unwrap();
        }
        revised.replace_range(default.range.clone(), &declaration);
    }
    let mut registered = parsed.entries.iter().filter(|entry| entry.overrides(part));
    if let Some(entry) = registered.next() {
        if registered.next().is_some() {
            return Err(format!("multiple content type overrides for {part}"));
        }
        if entry.attr("ContentType") == Some("application/xml") {
            return Ok(revised);
        }
        // A workbook already re-saved by Calc can have workbook-main on our
        // own part. It is being replaced with our XML again in this export.
        revised = remove(&revised, Wiring::ContentTypes, |entry| {
            entry.overrides(part)
        })?;
    }
    let part = quick_xml::escape::escape(part);
    append(
        &revised,
        Wiring::ContentTypes,
        &format!(r#"<Override PartName="/{part}" ContentType="application/xml"/>"#),
    )
}

/// `xml` with one more entry, last. `element` is the entry written with an
/// unprefixed name (`<Override PartName="…" ContentType="…"/>`); it takes
/// the prefix the root carries, so it lands in the root's namespace.
pub(crate) fn append(xml: &str, wiring: Wiring, element: &str) -> Result<String, String> {
    let parsed = parse(xml, wiring)?;
    let name = element
        .strip_prefix('<')
        .filter(|rest| rest.starts_with(|first: char| first.is_ascii_alphabetic()))
        .ok_or_else(|| format!("{element} is not one element"))?;
    let element = format!("<{}{name}", parsed.prefix);
    Ok(match parsed.root_close {
        Some(close) => format!("{}{element}{}", &xml[..close.start], &xml[close.start..]),
        // `<Types …/>`: opened to take the entry.
        None => {
            let open = &xml[parsed.root_open.clone()];
            format!(
                "{}{}>{element}</{}{}>{}",
                &xml[..parsed.root_open.start],
                open.strip_suffix("/>").unwrap_or(open),
                parsed.prefix,
                wiring.root(),
                &xml[parsed.root_open.end..]
            )
        }
    })
}

/// `xml` without the entries `unwanted` picks; everything else as written.
pub(crate) fn remove(
    xml: &str,
    wiring: Wiring,
    unwanted: impl Fn(&Entry) -> bool,
) -> Result<String, String> {
    let mut kept = String::with_capacity(xml.len());
    let mut cursor = 0;
    for entry in parse(xml, wiring)?.entries {
        if unwanted(&entry) {
            kept.push_str(&xml[cursor..entry.range.start]);
            cursor = entry.range.end;
        }
    }
    kept.push_str(&xml[cursor..]);
    Ok(kept)
}

/// The content type the package gives `part`: its `<Override>`, else the
/// `<Default>` for its extension.
fn content_type<'e>(content_types: &'e [Entry], part: &str) -> Option<&'e str> {
    let overridden = content_types.iter().find(|entry| entry.overrides(part));
    let extension = part.rsplit('/').next()?.rsplit_once('.')?.1;
    overridden
        .or_else(|| {
            content_types.iter().find(|entry| {
                entry.local == "Default"
                    && entry
                        .attr("Extension")
                        .is_some_and(|known| known.eq_ignore_ascii_case(extension))
            })
        })
        .and_then(|entry| entry.attr("ContentType"))
}

/// The part a relationship target names, resolved against the folder of
/// the part that owns the relationships (`""` for the package root).
fn resolve_target(owner_folder: &str, target: &str) -> String {
    let mut segments: Vec<&str> = match target.strip_prefix('/') {
        Some(_) => Vec::new(),
        None => owner_folder
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect(),
    };
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            segment => segments.push(segment),
        }
    }
    segments.join("/")
}

/// The `.rels` part of `part`: `xl/_rels/workbook.xml.rels`.
fn relationships_part(part: &str) -> String {
    match part.rsplit_once('/') {
        Some((folder, file)) => format!("{folder}/_rels/{file}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}

/// Refuse a staged workbook package another reader could not open: the
/// content types and root relationships must be what their names say, the
/// root must lead to exactly one main part that exists and is typed as a
/// workbook, every sheet the workbook lists must resolve to a part, and the
/// GlassWork manifest, when `manifest_part` is given, must be registered
/// exactly once in each. This reads what the package says, not what the
/// export meant to write.
pub(crate) fn verify_workbook_package(
    path: &Path,
    manifest_part: Option<(&str, &str)>,
) -> Result<(), String> {
    let refused = |problem: String| format!("The exported workbook would not open: {problem}");
    let file = std::fs::File::open(path).map_err(|error| refused(error.to_string()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| refused(error.to_string()))?;
    let names: HashSet<String> = crate::ooxml::zip_names(&mut archive)
        .map_err(&refused)?
        .into_iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let exists = |part: &str| names.contains(&part.to_ascii_lowercase());
    let mut text = |part: &str| -> Result<String, String> {
        crate::ooxml::zip_text_optional(&mut archive, part)
            .map_err(|error| refused(format!("{part}: {error}")))?
            .ok_or_else(|| refused(format!("it has no {part}")))
    };
    let read = |part: &str, xml: &str, wiring: Wiring| {
        entries(xml, wiring).map_err(|error| refused(format!("{part}: {error}")))
    };

    let content_types = read(
        CONTENT_TYPES_PART,
        &text(CONTENT_TYPES_PART)?,
        Wiring::ContentTypes,
    )?;
    let package_relationships = read(
        PACKAGE_RELATIONSHIPS_PART,
        &text(PACKAGE_RELATIONSHIPS_PART)?,
        Wiring::Relationships,
    )?;

    let main: Vec<&Entry> = package_relationships
        .iter()
        .filter(|entry| {
            entry.local == "Relationship"
                && entry
                    .attr("Type")
                    .is_some_and(|kind| OFFICE_DOCUMENT_TYPES.contains(&kind))
        })
        .collect();
    let [main] = main.as_slice() else {
        return Err(refused(format!(
            "{PACKAGE_RELATIONSHIPS_PART} names {} main document parts, not one",
            main.len()
        )));
    };
    if main.attr("TargetMode") == Some("External") {
        return Err(refused("its main document part is external".to_string()));
    }
    let workbook = resolve_target(
        "",
        main.attr("Target")
            .ok_or_else(|| refused("its main document relationship has no target".to_string()))?,
    );
    if !exists(&workbook) {
        return Err(refused(format!(
            "its main document part {workbook} is missing"
        )));
    }
    match content_type(&content_types, &workbook) {
        Some(kind) if WORKBOOK_CONTENT_TYPES.contains(&kind) => {}
        Some(kind) => {
            return Err(refused(format!(
                "{CONTENT_TYPES_PART} types {workbook} as {kind}, which is not a workbook"
            )))
        }
        None => {
            return Err(refused(format!(
                "{CONTENT_TYPES_PART} gives {workbook} no content type"
            )))
        }
    }

    // Every sheet the workbook lists resolves, through the workbook's own
    // relationships, to a part the package holds.
    let workbook_xml = text(&workbook)?;
    let workbook_rels_part = relationships_part(&workbook);
    let workbook_relationships = read(
        &workbook_rels_part,
        &text(&workbook_rels_part)?,
        Wiring::Relationships,
    )?;
    let folder = workbook.rsplit_once('/').map_or("", |(folder, _)| folder);
    let sheet_ids = workbook_sheet_relationship_ids(&workbook_xml)
        .map_err(|error| refused(format!("{workbook}: {error}")))?;
    if sheet_ids.is_empty() {
        return Err(refused(format!("{workbook} lists no sheets")));
    }
    for id in &sheet_ids {
        let target = workbook_relationships
            .iter()
            .find(|entry| entry.local == "Relationship" && entry.attr("Id") == Some(id))
            .and_then(|entry| entry.attr("Target"))
            .ok_or_else(|| {
                refused(format!(
                    "{workbook_rels_part} has no relationship {id} for a sheet"
                ))
            })?;
        let part = resolve_target(folder, target);
        if !exists(&part) {
            return Err(refused(format!("sheet part {part} is missing")));
        }
    }

    if let Some((part, relationship_type)) = manifest_part {
        if !exists(part) {
            return Err(refused(format!("{part} is missing")));
        }
        let overrides = content_types
            .iter()
            .filter(|entry| entry.overrides(part))
            .count();
        let relationships = package_relationships
            .iter()
            .filter(|entry| {
                entry.local == "Relationship"
                    && (entry.attr("Type") == Some(relationship_type)
                        || entry
                            .attr("Target")
                            .is_some_and(|target| resolve_target("", target) == part))
            })
            .count();
        if overrides != 1 || relationships != 1 {
            return Err(refused(format!(
                "{part} is registered {overrides} time(s) in {CONTENT_TYPES_PART} and \
                 {relationships} time(s) in {PACKAGE_RELATIONSHIPS_PART}, not once in each"
            )));
        }
        if content_type(&content_types, part) != Some("application/xml") {
            return Err(refused(format!("{part} must be typed as application/xml")));
        }
    }
    Ok(())
}

/// The relationship id of each `<sheet>` under the workbook's `<sheets>`,
/// each element in the workbook root's namespace and each id attribute in
/// a document-relationships namespace.
fn workbook_sheet_relationship_ids(workbook_xml: &str) -> Result<Vec<String>, String> {
    let mut reader = NsReader::from_str(
        workbook_xml
            .strip_prefix('\u{FEFF}')
            .unwrap_or(workbook_xml),
    );
    let expanded = |resolved: &ResolveResult| match resolved {
        ResolveResult::Bound(bound) => Some(bound.as_ref().to_vec()),
        _ => None,
    };
    let mut ids = Vec::new();
    let mut level = 0usize;
    let mut workbook_namespace: Option<Vec<u8>> = None;
    let mut in_sheets = false;
    loop {
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| error.to_string())?;
        let namespace = expanded(&resolved);
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                let empty = matches!(event, Event::Empty(_));
                let local = element.local_name();
                if level == 0 {
                    if local.as_ref() != b"workbook" || namespace.is_none() {
                        return Err("its root is not a workbook element".to_string());
                    }
                    workbook_namespace = namespace.clone();
                }
                let own = namespace.is_some() && namespace == workbook_namespace;
                if level == 1 && own && local.as_ref() == b"sheets" {
                    in_sheets = !empty;
                } else if level == 2 && in_sheets && own && local.as_ref() == b"sheet" {
                    let mut id = None;
                    for attribute in element.attributes() {
                        let attribute = attribute.map_err(|error| error.to_string())?;
                        let (resolved, name) = reader.resolver().resolve_attribute(attribute.key);
                        let in_relationships = matches!(
                            &resolved,
                            ResolveResult::Bound(bound) if DOCUMENT_RELATIONSHIP_NAMESPACES
                                .iter()
                                .any(|known| known.as_bytes() == bound.as_ref())
                        );
                        if in_relationships && name.as_ref() == b"id" {
                            id = Some(
                                crate::ooxml::unescaped_value(&attribute, reader.decoder())
                                    .map_err(|error| error.to_string())?,
                            );
                        }
                    }
                    ids.push(id.ok_or("a sheet has no relationship id")?);
                }
                if !empty {
                    level += 1;
                }
            }
            Event::End(_) => {
                level = level.saturating_sub(1);
                if level == 1 {
                    in_sheets = false;
                }
            }
            Event::Eof => return Ok(ids),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
    const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

    #[test]
    fn a_workbook_default_keeps_existing_part_types_and_the_manifest_stays_generic() {
        let part = "customXml/glassworkSpreadsheetManifest.xml";
        let mime = WORKBOOK_CONTENT_TYPES[1];
        let xml = format!(
            r#"<ct:Types xmlns:ct="{TYPES}"><ct:Default Extension="XML" ContentType="{mime}"/><ct:Override PartName="/vendor/item.xml" ContentType="application/item+xml"/></ct:Types>"#
        );
        let names = [
            CONTENT_TYPES_PART,
            "xl/root.xml",
            "other/a&b.XML",
            "vendor/item.xml",
            part,
        ];
        let revised =
            register_xml_part(&xml, part, || Ok(names.map(str::to_owned).to_vec())).unwrap();
        let types = entries(&revised, Wiring::ContentTypes).unwrap();
        assert!(!types.iter().any(|e| e.overrides(CONTENT_TYPES_PART)));
        for name in ["xl/root.xml", "other/a&b.XML"] {
            assert_eq!(content_type(&types, name), Some(mime));
        }
        assert_eq!(
            content_type(&types, "vendor/item.xml"),
            Some("application/item+xml")
        );
        assert_eq!(content_type(&types, part), Some("application/xml"));
        assert_eq!(
            register_xml_part(&revised, part, || Ok(names.map(str::to_owned).to_vec())).unwrap(),
            revised
        );
    }

    #[test]
    fn a_resaved_manifest_with_the_workbook_type_is_repaired_on_export() {
        let part = "customXml/glassworkSpreadsheetManifest.xml";
        let mime = WORKBOOK_CONTENT_TYPES[0];
        let entry = format!(r#"<Override PartName="/{part}" ContentType="{mime}"/>"#);
        let xml = format!(
            r#"<Types xmlns="{TYPES}"><Default Extension="xml" ContentType="application/xml"/>{entry}<Override PartName="/xl/workbook.xml" ContentType="{mime}"/></Types>"#
        );
        let revised = register_xml_part(&xml, part, || Ok(Vec::new())).unwrap();
        let types = entries(&revised, Wiring::ContentTypes).unwrap();
        assert_eq!(content_type(&types, "xl/workbook.xml"), Some(mime));
        assert_eq!(content_type(&types, part), Some("application/xml"));
        assert_eq!(types.iter().filter(|e| e.overrides(part)).count(), 1);
        let repeated_default = xml.replace(
            "</Types>",
            r#"<Default Extension="XML" ContentType="application/xml"/></Types>"#,
        );
        assert!(register_xml_part(&repeated_default, part, || Ok(Vec::new())).is_err());
        let duplicate = xml.replace("</Types>", &format!("{entry}</Types>"));
        assert!(register_xml_part(&duplicate, part, || Ok(Vec::new())).is_err());
    }

    #[test]
    fn an_entry_joins_the_part_in_the_roots_namespace_under_either_spelling() {
        let entry = r#"<Override PartName="/a.xml" ContentType="t"/>"#;
        let default =
            format!(r#"<Types xmlns="{TYPES}"><Default Extension="xml" ContentType="x"/></Types>"#);
        assert_eq!(
            append(&default, Wiring::ContentTypes, entry).unwrap(),
            format!(
                r#"<Types xmlns="{TYPES}"><Default Extension="xml" ContentType="x"/>{entry}</Types>"#
            )
        );
        let prefixed = format!(
            "\u{FEFF}<?xml version=\"1.0\"?><ct:Types xmlns:ct=\"{TYPES}\"><ct:Default Extension=\"xml\" ContentType=\"x\"/><!-- </Types> --></ct:Types>"
        );
        let appended = append(&prefixed, Wiring::ContentTypes, entry).unwrap();
        assert_eq!(
            appended,
            prefixed.replace(
                "</ct:Types>",
                r#"<ct:Override PartName="/a.xml" ContentType="t"/></ct:Types>"#
            )
        );
        let read = entries(&appended, Wiring::ContentTypes).unwrap();
        assert_eq!(read.len(), 2);
        assert!(read[1].overrides("A.XML"));
        // A self-closing root is opened, keeping what it declares.
        assert_eq!(
            append(
                &format!(r#"<r:Relationships xmlns:r="{RELS}"/>"#),
                Wiring::Relationships,
                r#"<Relationship Id="rId1"/>"#
            )
            .unwrap(),
            format!(
                r#"<r:Relationships xmlns:r="{RELS}"><r:Relationship Id="rId1"/></r:Relationships>"#
            )
        );
    }

    #[test]
    fn a_part_that_is_not_what_its_name_says_is_refused_not_replaced() {
        let entry = r#"<Override PartName="/a.xml" ContentType="t"/>"#;
        for not_types in [
            "",
            "<Types></Types>",
            r#"<Types xmlns="urn:other"/>"#,
            &format!(r#"<ct:Other xmlns:ct="{TYPES}"/>"#),
            &format!(r#"<Types xmlns="{TYPES}">"#),
            &format!(r#"<Relationships xmlns="{RELS}"/>"#),
        ] {
            assert!(
                append(not_types, Wiring::ContentTypes, entry).is_err(),
                "{not_types}"
            );
        }
    }

    #[test]
    fn only_entries_of_the_parts_namespace_are_read_or_removed() {
        let xml = format!(
            r#"<r:Relationships xmlns:r="{RELS}" xmlns:o="urn:other"><r:Relationship Id="rId1" Target="a &amp; b.xml"/><o:Relationship Id="rId1"/><r:Relationship Id="rId2" Target="c.xml"></r:Relationship></r:Relationships>"#
        );
        let read = entries(&xml, Wiring::Relationships).unwrap();
        assert_eq!(read.len(), 2);
        assert_eq!(read[0].attr("Target"), Some("a & b.xml"));
        assert_eq!(
            remove(&xml, Wiring::Relationships, |entry| entry.attr("Id")
                == Some("rId2"))
            .unwrap(),
            format!(
                r#"<r:Relationships xmlns:r="{RELS}" xmlns:o="urn:other"><r:Relationship Id="rId1" Target="a &amp; b.xml"/><o:Relationship Id="rId1"/></r:Relationships>"#
            )
        );
        assert_eq!(
            remove(&xml, Wiring::Relationships, |entry| entry.attr("Id")
                == Some("rId1"))
            .unwrap(),
            format!(
                r#"<r:Relationships xmlns:r="{RELS}" xmlns:o="urn:other"><o:Relationship Id="rId1"/><r:Relationship Id="rId2" Target="c.xml"></r:Relationship></r:Relationships>"#
            )
        );
    }

    #[test]
    fn targets_resolve_against_the_owning_parts_folder() {
        assert_eq!(resolve_target("", "xl/workbook.xml"), "xl/workbook.xml");
        assert_eq!(resolve_target("", "/xl/workbook.xml"), "xl/workbook.xml");
        assert_eq!(
            resolve_target("xl", "worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            resolve_target("xl", "/xl/worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            resolve_target("xl/worksheets", "../media/a.png"),
            "xl/media/a.png"
        );
        assert_eq!(
            relationships_part("xl/workbook.xml"),
            "xl/_rels/workbook.xml.rels"
        );
    }
}
