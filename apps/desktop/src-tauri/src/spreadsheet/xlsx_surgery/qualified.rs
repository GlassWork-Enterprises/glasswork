//! SpreadsheetML elements found by namespace and depth, not by spelling.
//!
//! A part may bind the SpreadsheetML namespace to a prefix
//! (`<x:worksheet xmlns:x="…">`, as the Open XML SDK writes it) instead of
//! making it the default. Both spell the same document, so the export finds
//! the elements it patches by (namespace, local name, depth) and writes what
//! it adds with the prefix the element it adds to carries.
//!
//! The namespace is the one the part's root element is in: the
//! transitional SpreadsheetML namespace, the Strict one, or none at all
//! where a part declares none (no office reader opens such a part, but it
//! is read as it always was). A name that only looks the same, in another
//! namespace or at another depth, is not the element.
//!
//! The writers above build their fragments with unprefixed names and pass
//! them through [`qualify`] where they are spliced in. Retained source text
//! inside a fragment already carries the part's prefix and is left as it is.

use std::borrow::Cow;
use std::ops::Range;

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, Reader};

use super::SurgeryResult;

/// Where one element of the part's own namespace sits in its text.
pub(super) struct Located {
    /// The start tag, or the whole element when it is self-closing.
    pub open: Range<usize>,
    /// The end tag; `None` for a self-closing element.
    pub close: Option<Range<usize>>,
    /// What the part writes before a name of its namespace here: `x:`, or
    /// nothing where the namespace is the default.
    pub prefix: String,
}

impl Located {
    /// The offset just past the element.
    pub fn end(&self) -> usize {
        self.close.as_ref().map_or(self.open.end, |close| close.end)
    }
}

/// The part's root element, when it is named `local`. Its end
/// tag is not looked for (`close` is `None`): `xml` may stop short of it.
pub(super) fn root(xml: &str, local: &str) -> SurgeryResult<Option<Located>> {
    Ok(locate(xml, local, 0, Some(1))?.pop())
}

/// The first child of the root named `local` in the root's namespace.
/// `xml` may stop short of the root's end tag.
pub(super) fn root_child(xml: &str, local: &str) -> SurgeryResult<Option<Located>> {
    Ok(locate(xml, local, 1, Some(1))?.pop())
}

/// Every child of the root named `local` in the root's namespace, in order.
pub(super) fn root_children(xml: &str, local: &str) -> SurgeryResult<Vec<Located>> {
    locate(xml, local, 1, None)
}

/// Every child of a child of the root named `local` in the root's
/// namespace, in order: a workbook's `definedName`s, a sheet's `tabColor`.
pub(super) fn root_grandchildren(xml: &str, local: &str) -> SurgeryResult<Vec<Located>> {
    locate(xml, local, 2, None)
}

/// How many elements named `local` in the root's namespace sit `depth`
/// levels below the root (the root itself is 0).
pub(super) fn count(xml: &str, local: &str, depth: usize) -> SurgeryResult<usize> {
    let mut reader = NsReader::from_str(xml.strip_prefix('\u{FEFF}').unwrap_or(xml));
    let (mut level, mut found) = (0usize, 0usize);
    let mut part_namespace: Option<Vec<u8>> = None;
    loop {
        let (namespace, event) = reader.read_resolved_event()?;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                let namespace = expanded(&namespace);
                if level == 0 {
                    part_namespace = namespace.clone().flatten();
                }
                if level == depth
                    && namespace.as_ref() == Some(&part_namespace)
                    && element.local_name().as_ref() == local.as_bytes()
                {
                    found += 1;
                }
                if matches!(event, Event::Start(_)) {
                    level += 1;
                }
            }
            Event::End(_) => level = level.saturating_sub(1),
            Event::Eof => return Ok(found),
            _ => {}
        }
    }
}

/// The namespace an element name resolved to: `Some(None)` for none at all,
/// `None` for a prefix nothing declares.
fn expanded(namespace: &ResolveResult) -> Option<Option<Vec<u8>>> {
    match namespace {
        ResolveResult::Bound(bound) => Some(Some(bound.as_ref().to_vec())),
        ResolveResult::Unbound => Some(None),
        ResolveResult::Unknown(_) => None,
    }
}

/// `element` holding `content` instead of what it held. Its start and end
/// tags stay as written, so a namespace it declares itself still binds what
/// goes inside; a self-closing element is opened to take the content.
pub(super) fn with_content(xml: &str, element: &Located, local: &str, content: &str) -> String {
    let open = &xml[element.open.clone()];
    match &element.close {
        Some(close) => format!("{open}{content}{}", &xml[close.clone()]),
        None => format!(
            "{}>{content}</{}{local}>",
            open.strip_suffix("/>").unwrap_or(open),
            element.prefix
        ),
    }
}

/// The children of one collection item (a `<font>`, an `<xf>`) as written,
/// with the ones in the part's namespace named. A child of another
/// namespace that shares a local name (`<k:b/>` beside `<b/>`) is not one
/// of them: it is carried along and never read or replaced.
#[derive(Debug, Default, Clone)]
pub(super) struct RawChildren {
    xml: String,
    /// Where each child of the part's namespace sits in `xml`, by local name.
    own: Vec<(Range<usize>, String)>,
}

impl RawChildren {
    /// The first child named `local` in the part's namespace, as written.
    pub fn own(&self, local: &str) -> Option<&str> {
        self.own
            .iter()
            .find(|(_, name)| name == local)
            .map(|(range, _)| &self.xml[range.clone()])
    }

    /// The children as written, less every one named in `locals` in the
    /// part's namespace.
    pub fn without(&self, locals: &[&str]) -> String {
        let mut kept = String::with_capacity(self.xml.len());
        let mut cursor = 0;
        for (range, name) in &self.own {
            if locals.contains(&name.as_str()) {
                kept.push_str(&self.xml[cursor..range.start]);
                cursor = range.end;
            }
        }
        kept.push_str(&self.xml[cursor..]);
        kept
    }

    /// The children of the one `<i>` in `fragment`'s place: a fragment with
    /// no namespace context, where an unprefixed name is the part's.
    #[cfg(test)]
    pub fn from_fragment(fragment: &str) -> Self {
        let xml = format!("<r><c><i>{fragment}</i></c></r>");
        let mut found = items(&xml, "c", "i").unwrap();
        found.remove(0).children
    }
}

/// One item of a collection: its start tag and its children.
pub(super) struct Item {
    /// The start tag, or the whole element when it is self-closing.
    pub open: Range<usize>,
    pub children: RawChildren,
}

/// The `item` elements of the root's `collection` child, in order, each in
/// the root's namespace. An element of another namespace inside the
/// collection is not an item and takes no index.
pub(super) fn items(xml: &str, collection: &str, item: &str) -> SurgeryResult<Vec<Item>> {
    struct Open {
        tag: Range<usize>,
        inner_start: usize,
        own: Vec<(Range<usize>, String)>,
        child: Option<(usize, String)>,
    }
    let body = xml.strip_prefix('\u{FEFF}').unwrap_or(xml);
    let bom = xml.len() - body.len();
    let mut reader = NsReader::from_str(body);
    let mut found = Vec::new();
    let mut level = 0usize;
    let mut part_namespace: Option<Vec<u8>> = None;
    let mut in_collection = false;
    let mut current: Option<Open> = None;
    loop {
        let start = bom + position(&reader)?;
        let (namespace, event) = reader.read_resolved_event()?;
        let namespace = expanded(&namespace);
        let end = bom + position(&reader)?;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                let empty = matches!(event, Event::Empty(_));
                if level == 0 {
                    part_namespace = namespace.clone().flatten();
                }
                let own = namespace.as_ref() == Some(&part_namespace);
                let local = element.local_name();
                let named = |name: &str| own && local.as_ref() == name.as_bytes();
                match level {
                    1 if named(collection) => {
                        if empty {
                            return Ok(found);
                        }
                        in_collection = true;
                    }
                    2 if in_collection && named(item) => {
                        if empty {
                            found.push(Item {
                                open: start..end,
                                children: RawChildren::default(),
                            });
                        } else {
                            current = Some(Open {
                                tag: start..end,
                                inner_start: end,
                                own: Vec::new(),
                                child: None,
                            });
                        }
                    }
                    3 if own => {
                        if let Some(open) = current.as_mut() {
                            let name = String::from_utf8_lossy(local.as_ref()).into_owned();
                            if empty {
                                open.own.push((start..end, name));
                            } else {
                                open.child = Some((start, name));
                            }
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
                match level {
                    3 => {
                        if let Some(open) = current.as_mut() {
                            if let Some((child_start, name)) = open.child.take() {
                                open.own.push((child_start..end, name));
                            }
                        }
                    }
                    2 => {
                        if let Some(open) = current.take() {
                            let shift = open.inner_start;
                            found.push(Item {
                                open: open.tag,
                                children: RawChildren {
                                    xml: xml[shift..start].to_string(),
                                    own: open
                                        .own
                                        .into_iter()
                                        .map(|(range, name)| {
                                            (range.start - shift..range.end - shift, name)
                                        })
                                        .collect(),
                                },
                            });
                        }
                    }
                    1 if in_collection => return Ok(found),
                    _ => {}
                }
            }
            Event::Eof => return Ok(found),
            _ => {}
        }
    }
}

fn locate(
    xml: &str,
    local: &str,
    depth: usize,
    limit: Option<usize>,
) -> SurgeryResult<Vec<Located>> {
    // The reader's positions do not count a leading byte-order mark.
    let body = xml.strip_prefix('\u{FEFF}').unwrap_or(xml);
    let bom = xml.len() - body.len();
    let mut reader = NsReader::from_str(body);
    let mut found = Vec::new();
    let mut level = 0usize;
    // The namespace the root is in; `None` for a root in no namespace.
    let mut part_namespace: Option<Vec<u8>> = None;
    while limit.is_none_or(|limit| found.len() < limit) {
        let start = bom + position(&reader)?;
        let (namespace, event) = reader.read_resolved_event()?;
        let namespace = match namespace {
            ResolveResult::Bound(bound) => Some(Some(bound.as_ref().to_vec())),
            ResolveResult::Unbound => Some(None),
            // An undeclared prefix names nothing.
            ResolveResult::Unknown(_) => None,
        };
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                let empty = matches!(event, Event::Empty(_));
                if level == 0 {
                    part_namespace = namespace.clone().flatten();
                }
                if level != depth
                    || namespace.as_ref() != Some(&part_namespace)
                    || element.local_name().as_ref() != local.as_bytes()
                {
                    if !empty {
                        level += 1;
                    }
                    continue;
                }
                let prefix = match element.name().prefix() {
                    Some(prefix) => format!("{}:", String::from_utf8_lossy(prefix.as_ref())),
                    None => String::new(),
                };
                // Fragments are qualified by adding the prefix to unprefixed
                // names. Where another namespace is the default, retained
                // source text may hold unprefixed names of its own.
                if !prefix.is_empty() {
                    if let ResolveResult::Bound(default) =
                        reader.resolver().resolve_prefix(None, true)
                    {
                        if Some(default.as_ref()) != part_namespace.as_deref() {
                            return Err(format!(
                                "{local} is written with the prefix {prefix} beside another \
                                 default namespace, which the in-place export does not patch"
                            )
                            .into());
                        }
                    }
                }
                let open = start..bom + position(&reader)?;
                let close = if empty || depth == 0 {
                    None
                } else {
                    let content = reader.read_to_end(element.name())?;
                    let close_start = usize::try_from(content.end)
                        .map_err(|_| "XML part is too large to address")?;
                    Some(bom + close_start..bom + position(&reader)?)
                };
                found.push(Located {
                    open,
                    close,
                    prefix,
                });
            }
            Event::End(_) => level = level.saturating_sub(1),
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(found)
}

fn position(reader: &NsReader<&[u8]>) -> SurgeryResult<usize> {
    Ok(
        usize::try_from(reader.buffer_position())
            .map_err(|_| "XML part is too large to address")?,
    )
}

/// A fragment the export built with unprefixed SpreadsheetML names, spelled
/// for an element that carries `prefix`: every unprefixed element name gains
/// it. Names that have a prefix are retained source text or another
/// namespace and stay; so does anything under an element that sets a
/// default namespace of its own. Borrowed when there is nothing to add.
pub(super) fn qualify<'f>(fragment: &'f str, prefix: &str) -> SurgeryResult<Cow<'f, str>> {
    if prefix.is_empty() || fragment.is_empty() {
        return Ok(Cow::Borrowed(fragment));
    }
    let mut reader = Reader::from_str(fragment);
    let mut out = String::with_capacity(fragment.len() + fragment.len() / 8);
    let mut copied = 0usize;
    // Depth inside an element that declares its own default namespace.
    let mut own_default = 0usize;
    loop {
        let start = usize::try_from(reader.buffer_position())
            .map_err(|_| "XML fragment is too large to address")?;
        let name_at = match reader.read_event()? {
            Event::Start(element) => {
                if own_default > 0 || declares_default(&element)? {
                    own_default += 1;
                    None
                } else {
                    element.name().prefix().is_none().then_some(start + 1)
                }
            }
            Event::Empty(element) => (own_default == 0
                && !declares_default(&element)?
                && element.name().prefix().is_none())
            .then_some(start + 1),
            Event::End(element) => {
                if own_default > 0 {
                    own_default -= 1;
                    None
                } else {
                    element.name().prefix().is_none().then_some(start + 2)
                }
            }
            Event::Eof => break,
            _ => None,
        };
        if let Some(name_at) = name_at {
            out.push_str(&fragment[copied..name_at]);
            out.push_str(prefix);
            copied = name_at;
        }
    }
    out.push_str(&fragment[copied..]);
    Ok(Cow::Owned(out))
}

/// The first element in no namespace inside a part whose root is in one:
/// what a writer leaves when it adds `<drawing/>` to an `<x:worksheet>`.
/// Readers skip or refuse such an element, so the export must not ship it.
/// `None` for a part that has none, and for one whose root declares no
/// namespace either.
pub(super) fn first_unqualified_element(xml: &str) -> SurgeryResult<Option<String>> {
    let mut reader = NsReader::from_str(xml.strip_prefix('\u{FEFF}').unwrap_or(xml));
    let mut at_root = true;
    loop {
        match reader.read_resolved_event()? {
            (_, Event::Eof) => return Ok(None),
            (namespace, Event::Start(element) | Event::Empty(element)) => {
                let unbound = matches!(namespace, ResolveResult::Unbound);
                if at_root && unbound {
                    return Ok(None);
                }
                at_root = false;
                if unbound {
                    return Ok(Some(
                        String::from_utf8_lossy(element.name().as_ref()).into_owned(),
                    ));
                }
            }
            _ => {}
        }
    }
}

fn declares_default(element: &BytesStart) -> SurgeryResult<bool> {
    for attribute in element.attributes() {
        if attribute?.key.as_ref() == b"xmlns" {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: &str = "xmlns:x=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"";
    const DEFAULT: &str = "xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"";

    fn text<'x>(xml: &'x str, range: &Range<usize>) -> &'x str {
        &xml[range.clone()]
    }

    #[test]
    fn a_root_child_is_found_under_either_spelling() {
        let prefixed = format!("<x:worksheet {X}><x:cols a=\"1\"><x:col/></x:cols></x:worksheet>");
        let cols = root_child(&prefixed, "cols").unwrap().unwrap();
        assert_eq!(text(&prefixed, &cols.open), "<x:cols a=\"1\">");
        assert_eq!(text(&prefixed, cols.close.as_ref().unwrap()), "</x:cols>");
        assert_eq!(cols.prefix, "x:");
        assert_eq!(&prefixed[cols.end()..], "</x:worksheet>");

        let default = format!("<worksheet {DEFAULT}><cols/><sheetData/></worksheet>");
        let cols = root_child(&default, "cols").unwrap().unwrap();
        assert_eq!(text(&default, &cols.open), "<cols/>");
        assert!(cols.close.is_none());
        assert_eq!(cols.prefix, "");
    }

    #[test]
    fn a_name_in_another_namespace_or_at_another_depth_is_not_the_element() {
        // `other:cols` is not SpreadsheetML; the nested `x:cols` is not a
        // child of the root; `x:colsX` only starts with the name.
        let xml = format!(
            "<x:worksheet {X} xmlns:other=\"urn:other\"><other:cols/><x:colsX/>\
             <x:extLst><x:ext><x:cols/></x:ext></x:extLst><cols/></x:worksheet>"
        );
        assert!(root_child(&xml, "cols").unwrap().is_none());
        // A part with no namespace at all is read by unprefixed name.
        let bare = "<worksheet xmlns:o=\"urn:other\"><o:cols/><cols a=\"1\"/></worksheet>";
        let cols = root_child(bare, "cols").unwrap().unwrap();
        assert_eq!(text(bare, &cols.open), "<cols a=\"1\"/>");
        assert_eq!(cols.prefix, "");
        // The Strict namespace is the part's own just as the transitional is.
        let strict = "<s:worksheet xmlns:s=\"http://purl.oclc.org/ooxml/spreadsheetml/main\">\
                      <s:cols/></s:worksheet>";
        assert_eq!(root_child(strict, "cols").unwrap().unwrap().prefix, "s:");
        assert!(root(&xml, "worksheet").unwrap().is_some());
        assert!(root(&xml, "styleSheet").unwrap().is_none());
    }

    #[test]
    fn a_part_cut_before_the_roots_end_and_a_byte_order_mark_are_read() {
        let cut =
            format!("\u{FEFF}<?xml version=\"1.0\"?><x:worksheet {X}><x:dimension ref=\"A1\"/>");
        let dimension = root_child(&cut, "dimension").unwrap().unwrap();
        assert_eq!(text(&cut, &dimension.open), "<x:dimension ref=\"A1\"/>");
        assert!(root_child(&cut, "cols").unwrap().is_none());
    }

    #[test]
    fn every_matching_child_is_listed_in_order() {
        let xml = format!("<x:sst {X}><x:si><x:t>a</x:t></x:si><x:si/><x:other/></x:sst>");
        let items = root_children(&xml, "si").unwrap();
        let spans: Vec<&str> = items
            .iter()
            .map(|item| &xml[item.open.start..item.end()])
            .collect();
        assert_eq!(spans, ["<x:si><x:t>a</x:t></x:si>", "<x:si/>"]);
    }

    #[test]
    fn a_prefix_beside_another_default_namespace_is_refused() {
        let xml = format!("<x:worksheet {X} xmlns=\"urn:other\"><x:sheetData/></x:worksheet>");
        let error = root_child(&xml, "sheetData").err().unwrap().to_string();
        assert!(error.contains("another default namespace"), "{error}");
        // Both spellings bound to SpreadsheetML is one namespace.
        let both = format!("<x:worksheet {X} {DEFAULT}><x:sheetData/></x:worksheet>");
        assert!(root_child(&both, "sheetData").unwrap().is_some());
    }

    #[test]
    fn qualifying_adds_the_prefix_to_unprefixed_names_only() {
        let fragment =
            "<row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><x:is><x:t>kept &lt;c&gt;</x:t></x:is></c>\
                        <c r=\"B1\"><f>1&lt;2</f><v>1</v></c><c r=\"C1\"/></row>";
        assert_eq!(
            qualify(fragment, "x:").unwrap(),
            "<x:row r=\"1\"><x:c r=\"A1\" t=\"inlineStr\"><x:is><x:t>kept &lt;c&gt;</x:t></x:is></x:c>\
             <x:c r=\"B1\"><x:f>1&lt;2</x:f><x:v>1</x:v></x:c><x:c r=\"C1\"/></x:row>"
        );
        assert!(matches!(qualify(fragment, "").unwrap(), Cow::Borrowed(_)));
    }

    #[test]
    fn an_element_in_no_namespace_is_found_only_under_a_namespaced_root() {
        let stray = format!("<x:worksheet {X}><x:sheetData/><drawing/></x:worksheet>");
        assert_eq!(
            first_unqualified_element(&stray).unwrap().as_deref(),
            Some("drawing")
        );
        let clean = format!("<x:worksheet {X}><x:sheetData/><x:drawing/></x:worksheet>");
        assert_eq!(first_unqualified_element(&clean).unwrap(), None);
        let default = format!("<worksheet {DEFAULT}><sheetData/><drawing/></worksheet>");
        assert_eq!(first_unqualified_element(&default).unwrap(), None);
        // An element that undeclares the default namespace is in none.
        let undeclared = format!("<worksheet {DEFAULT}><drawing xmlns=\"\"/></worksheet>");
        assert_eq!(
            first_unqualified_element(&undeclared).unwrap().as_deref(),
            Some("drawing")
        );
        assert_eq!(
            first_unqualified_element("<worksheet><drawing/></worksheet>").unwrap(),
            None
        );
    }

    #[test]
    fn the_export_gate_refuses_a_part_with_an_element_in_no_namespace() {
        let part = |xml: String| {
            let mut replacements = std::collections::BTreeMap::from([(
                "xl/worksheets/sheet1.xml".to_string(),
                xml.into_bytes(),
            )]);
            super::super::ensure_replacements_well_formed(&mut replacements)
        };
        let error = part(format!(
            "<x:worksheet {X}><x:sheetData/><drawing/></x:worksheet>"
        ))
        .unwrap_err()
        .to_string();
        assert!(error.contains("<drawing> is in no namespace"), "{error}");
        assert!(part(format!(
            "<x:worksheet {X}><x:sheetData/><x:drawing/></x:worksheet>"
        ))
        .is_ok());
    }

    #[test]
    fn qualifying_leaves_an_element_with_its_own_default_namespace() {
        let fragment = "<xf><alignment/><ext xmlns=\"urn:own\"><inner/></ext><protection/></xf>";
        assert_eq!(
            qualify(fragment, "x:").unwrap(),
            "<x:xf><x:alignment/><ext xmlns=\"urn:own\"><inner/></ext><x:protection/></x:xf>"
        );
    }
}
