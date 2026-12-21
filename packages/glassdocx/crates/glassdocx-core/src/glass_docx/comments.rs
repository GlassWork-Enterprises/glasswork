//! Retained Word comments and native reply graphs. Surgical edits preserve
//! unrelated definitions, anchors, durable identities and opaque metadata.

use quick_xml::{events::Event, name::ResolveResult, NsReader, Reader};
use std::collections::BTreeMap;

use super::{attribute, package::Package, wml};

pub(super) const COMMENTS_PART: &str = "word/comments.xml";
const STRICT_WORD_NS: &[u8] = b"http://purl.oclc.org/ooxml/wordprocessingml/main";
pub(super) const COMMENTS_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";
pub(super) const COMMENTS_RELATIONSHIP: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
const STRICT_COMMENTS_REL: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/comments";

#[derive(Debug)]
pub(super) struct Deletion {
    pub patches: Vec<(String, Vec<u8>)>,
    /// Original ordinals, removed in descending order by the operation loop.
    pub paragraph_ordinals: Vec<usize>,
}

#[derive(Clone, Copy)]
enum Kind {
    Comment(i64),
    Marker(i64),
    Linked,
    Other,
}

#[derive(Default)]
struct Markup {
    comments: Vec<(i64, wml::Span)>,
    markers: Vec<(i64, wml::Span)>,
    linked: Vec<wml::Span>,
    extensions: bool,
}

fn is_word(namespace: ResolveResult<'_>) -> bool {
    matches!(namespace, ResolveResult::Bound(namespace) if namespace.as_ref() == super::tables::WML_NAMESPACE.as_bytes() || namespace.as_ref() == STRICT_WORD_NS)
}

fn parse_id(id: &str) -> Result<i64, String> {
    id.parse().map_err(|_| {
        format!("comment id {id:?} is not a supported integer; inspect the document again")
    })
}

fn extended_relationship(kind: &str) -> bool {
    kind.to_ascii_lowercase().contains("/comments")
        && kind != COMMENTS_RELATIONSHIP
        && kind != STRICT_COMMENTS_REL
        && !ThreadPartKind::ALL
            .into_iter()
            .any(|known| kind == known.relationship())
}

fn record(markup: &mut Markup, kind: Kind, span: wml::Span) {
    match kind {
        Kind::Comment(id) => markup.comments.push((id, span)),
        Kind::Marker(id) => markup.markers.push((id, span)),
        Kind::Linked => markup.linked.push(span),
        Kind::Other => (),
    }
}

/// Namespace-aware matching avoids deleting another vocabulary's `comment`
/// or `id`, while byte ranges retain every unselected element verbatim.
fn scan(xml: &str) -> Result<Markup, String> {
    let mut reader = NsReader::from_str(xml);
    let mut stack: Vec<(usize, Kind)> = Vec::new();
    let mut markup = Markup::default();
    loop {
        let start = reader.buffer_position() as usize;
        match reader
            .read_event()
            .map_err(|error| format!("invalid comment markup: {error}"))?
        {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                let (Event::Start(element) | Event::Empty(element)) = &event else {
                    unreachable!();
                };
                if stack
                    .last()
                    .is_some_and(|(_, kind)| matches!(kind, Kind::Marker(_)))
                {
                    return Err("a comment marker contains child elements; open it in Word".into());
                }
                let local = element.local_name();
                let name = local.as_ref();
                let word = is_word(reader.resolver().resolve_element(element.name()).0);
                let comment = word && name == b"comment";
                let marker = word
                    && matches!(
                        name,
                        b"commentRangeStart" | b"commentRangeEnd" | b"commentReference"
                    );
                if name == b"Relationship"
                    && attribute(element, b"Type")?.is_some_and(|kind| extended_relationship(&kind))
                {
                    markup.extensions = true;
                }
                if !word
                    && String::from_utf8_lossy(name)
                        .to_ascii_lowercase()
                        .contains("comment")
                {
                    markup.extensions = true;
                }
                let kind = if comment || marker {
                    let mut id = None;
                    for attribute in element.attributes() {
                        let attribute = attribute.map_err(|error| error.to_string())?;
                        let (namespace, local) = reader.resolver().resolve_attribute(attribute.key);
                        if is_word(namespace) && local.as_ref() == b"id" {
                            id = Some(parse_id(
                                &super::unescaped_value(&attribute, reader.decoder())
                                    .map_err(|e| e.to_string())?,
                            )?);
                        } else if comment
                            && attribute.key.as_ref() != b"xmlns"
                            && !attribute.key.as_ref().starts_with(b"xmlns:")
                            && !(is_word(reader.resolver().resolve_attribute(attribute.key).0)
                                && matches!(local.as_ref(), b"author" | b"date" | b"initials"))
                        {
                            // Reply/durable metadata must not be discarded on an
                            // otherwise classic-looking comment definition.
                            markup.extensions = true;
                        }
                    }
                    let id = id.ok_or("comment markup has no WordprocessingML id")?;
                    if comment {
                        Kind::Comment(id)
                    } else {
                        Kind::Marker(id)
                    }
                } else if word
                    && (name.ends_with(b"Start")
                        || name.ends_with(b"End")
                        || matches!(name, b"footnoteReference" | b"endnoteReference"))
                {
                    Kind::Linked
                } else {
                    Kind::Other
                };
                if matches!(event, Event::Start(_)) {
                    stack.push((start, kind));
                } else {
                    record(
                        &mut markup,
                        kind,
                        wml::Span {
                            start,
                            end: reader.buffer_position() as usize,
                        },
                    );
                }
            }
            Event::End(_) => {
                let (start, kind) = stack
                    .pop()
                    .ok_or("comment markup closes an unopened element")?;
                record(
                    &mut markup,
                    kind,
                    wml::Span {
                        start,
                        end: reader.buffer_position() as usize,
                    },
                );
            }
            event @ (Event::Text(_) | Event::GeneralRef(_))
                if stack
                    .last()
                    .is_some_and(|(_, kind)| matches!(kind, Kind::Marker(_))) =>
            {
                if !super::event_text(&event)
                    .map_err(|e| e.to_string())?
                    .trim()
                    .is_empty()
                {
                    return Err("a comment marker contains text; open it in Word".into());
                }
            }
            Event::CData(_)
                if stack
                    .last()
                    .is_some_and(|(_, kind)| matches!(kind, Kind::Marker(_))) =>
            {
                return Err("a comment marker contains text; open it in Word".into());
            }
            Event::Eof => {
                if !stack.is_empty() {
                    return Err("comment markup has unclosed elements".into());
                }
                return Ok(markup);
            }
            _ => (),
        }
    }
}

fn extension_refusal() -> String {
    "this document uses threaded or extended comments; delete the comment in Word so its linked metadata stays consistent".into()
}

fn refuse_extensions(package: &Package) -> Result<(), String> {
    thread_parts(package).map(|_| ())
}

fn remove_spans(xml: &str, mut spans: Vec<wml::Span>) -> String {
    spans.sort_by_key(|span| std::cmp::Reverse(span.start));
    let mut result = xml.to_string();
    for span in spans {
        result.replace_range(span.start..span.end, "");
    }
    result
}

/// OPC declares XML by content type, not filename. A renamed/uppercase
/// story must be inspected so unsupported anchors can refuse explicitly.
fn xml_parts(package: &Package) -> Result<Vec<&str>, String> {
    let mut overrides = BTreeMap::new();
    let mut defaults = BTreeMap::new();
    let mut reader = Reader::from_str(package.xml("[Content_Types].xml")?);
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element) => {
                if let Some(kind) = attribute(&element, b"ContentType")? {
                    let kind = kind.to_ascii_lowercase();
                    if let Some(name) = attribute(&element, b"PartName")? {
                        overrides.insert(name.trim_start_matches('/').to_string(), kind);
                    } else if let Some(extension) = attribute(&element, b"Extension")? {
                        defaults.insert(extension.to_ascii_lowercase(), kind);
                    }
                }
            }
            Event::Eof => break,
            _ => (),
        }
    }
    Ok(package
        .part_names()
        .filter(|name| {
            let extension = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            extension == "xml"
                || extension == "rels"
                || overrides
                    .get(*name)
                    .or_else(|| defaults.get(&extension))
                    .is_some_and(|kind| kind.ends_with("+xml") || kind.ends_with("/xml"))
        })
        .collect())
}

fn comment_xml<'a>(package: &'a Package, name: &str) -> Result<&'a str, String> {
    let xml = package.xml(name)?;
    // UTF-16 ASCII can technically decode as UTF-8 with embedded NULs.
    // Never let a lexical prefilter hide such an unsupported XML story.
    if xml.contains('\0') {
        return Err(format!(
            "comment inspection requires UTF-8 XML in {name}; open it in Word"
        ));
    }
    Ok(xml)
}

pub(super) fn plan(package: &Package, comment_id: &str) -> Result<Deletion, String> {
    let id = parse_id(comment_id)?;
    refuse_extensions(package)?;
    let comments = comment_xml(package, COMMENTS_PART)?;
    let markup = scan(comments)?;
    if markup.extensions {
        return Err(extension_refusal());
    }
    let selected: Vec<_> = markup
        .comments
        .iter()
        .filter_map(|(found, span)| (*found == id).then_some(*span))
        .collect();
    let [selected] = selected.as_slice() else {
        return Err(format!("comment {comment_id:?} must identify exactly one existing comment; inspect the document again"));
    };
    let inside = |span: &wml::Span| span.start >= selected.start && span.end <= selected.end;
    if markup
        .comments
        .iter()
        .any(|(_, span)| inside(span) && span != selected)
    {
        return Err(
            "nested comment definitions are unsupported; delete the comment in Word".into(),
        );
    }
    if markup.linked.iter().any(inside) || markup.markers.iter().any(|(_, span)| inside(span)) {
        return Err(format!("comment {comment_id} contains linked anchors or note/comment references; delete it in Word"));
    }
    if markup.markers.iter().any(|(found, _)| *found == id) {
        return Err(format!(
            "comment {comment_id} is referenced inside another comment; delete it in Word"
        ));
    }
    let threads = read_threads(package)?;
    let selected_id = threads
        .keys()
        .find(|candidate| parse_id(candidate).ok() == Some(id))
        .ok_or("selected comment is missing from the reply graph")?;
    let replies: Vec<_> = threads
        .iter()
        .filter(|(_, metadata)| metadata.parent_id.as_ref() == Some(selected_id))
        .map(|(id, _)| id.as_str())
        .collect();
    if !replies.is_empty() {
        return Err(format!("comment {selected_id} has replies {}; delete those replies first so their conversation is preserved", replies.join(", ")));
    }
    let thread = &threads[selected_id];
    let metadata_parts = thread_parts(package)?;
    let paragraph_ordinals = wml::paragraph_spans(comments)?
        .iter()
        .enumerate()
        .filter_map(|(index, span)| inside(span).then_some(index))
        .collect();
    let mut patches = vec![(
        COMMENTS_PART.to_string(),
        remove_spans(comments, vec![*selected]).into_bytes(),
    )];
    for name in xml_parts(package)? {
        if name == COMMENTS_PART || metadata_parts.iter().any(|part| part.path == name) {
            continue;
        }
        let xml = comment_xml(package, name)?;
        let markup = scan(xml)?;
        if markup.extensions || !markup.comments.is_empty() {
            return Err(extension_refusal());
        }
        let spans: Vec<_> = markup
            .markers
            .into_iter()
            .filter_map(|(found, span)| (found == id).then_some(span))
            .collect();
        if !spans.is_empty() {
            if !super::is_semantic_part(name) {
                return Err(format!("comment {comment_id} has anchors in unsupported part {name}; delete it in Word"));
            }
            patches.push((name.to_string(), remove_spans(xml, spans).into_bytes()));
        }
    }
    for part in metadata_parts {
        let (attr, expected) = if part.kind == ThreadPartKind::Extensible {
            ("durableId", thread.durable_id.as_deref())
        } else {
            ("paraId", thread.paragraph_id.as_deref())
        };
        let spans = part
            .nodes
            .iter()
            .filter(|node| node.parent == Some(0))
            .filter_map(|node| {
                let value = node.attr(part.kind.namespace(), attr)?;
                (hex_id(value, part.kind == ThreadPartKind::Extensible)
                    .ok()
                    .as_deref()
                    == expected)
                    .then_some(node.span)
            })
            .collect::<Vec<_>>();
        if !spans.is_empty() {
            patches.push((
                part.path.clone(),
                remove_spans(comment_xml(package, &part.path)?, spans).into_bytes(),
            ));
        }
    }
    Ok(Deletion {
        patches,
        paragraph_ordinals,
    })
}

pub(super) fn verify_deleted(package: &Package, comment_id: &str) -> Result<(), String> {
    let id = parse_id(comment_id)?;
    read_threads(package)?;
    for name in xml_parts(package)? {
        let markup = scan(comment_xml(package, name)?)?;
        if markup
            .comments
            .iter()
            .chain(&markup.markers)
            .any(|(found, _)| *found == id)
        {
            return Err(format!(
                "comment {comment_id} or one of its linked marks remains in {name}"
            ));
        }
    }
    Ok(())
}

// Microsoft MS-DOCX: CT_CommentEx binds replies by the LAST paragraph's
// w14:paraId. CT_CommentId maps that paraId to durableId; CT_CommentExtensible
// attaches UTC/conversation metadata to durableId. Keep those three edges
// separate and retain unmodified entry bytes (including reaction extensions).
// https://learn.microsoft.com/en-us/openspecs/office_standards/ms-docx/9660dacc-2ceb-4352-87d2-42ba1184f522
// https://learn.microsoft.com/en-us/openspecs/office_standards/ms-docx/9c360cd7-653f-4d82-82be-7bda2488c0c1
// https://learn.microsoft.com/en-us/openspecs/office_standards/ms-docx/a7b57225-42e5-43e7-8d98-d90eabf3ca25
const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const PACKAGE_RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CONTENT_TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const DOCUMENT_RELS: &str = "word/_rels/document.xml.rels";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ThreadPartKind {
    Extended,
    Ids,
    Extensible,
}
impl ThreadPartKind {
    const ALL: [Self; 3] = [Self::Extended, Self::Ids, Self::Extensible];
    fn namespace(self) -> &'static str {
        match self {
            Self::Extended => "http://schemas.microsoft.com/office/word/2012/wordml",
            Self::Ids => "http://schemas.microsoft.com/office/word/2016/wordml/cid",
            Self::Extensible => "http://schemas.microsoft.com/office/word/2018/wordml/cex",
        }
    }
    fn root(self) -> &'static str {
        match self {
            Self::Extended => "commentsEx",
            Self::Ids => "commentsIds",
            Self::Extensible => "commentsExtensible",
        }
    }
    fn entry(self) -> &'static str {
        match self {
            Self::Extended => "commentEx",
            Self::Ids => "commentId",
            Self::Extensible => "commentExtensible",
        }
    }
    fn path(self) -> &'static str {
        match self {
            Self::Extended => "word/commentsExtended.xml",
            Self::Ids => "word/commentsIds.xml",
            Self::Extensible => "word/commentsExtensible.xml",
        }
    }
    fn content_type(self) -> &'static str {
        match self {
        Self::Extended => "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml",
        Self::Ids => "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml",
        Self::Extensible => "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtensible+xml",
    }
    }
    fn relationship(self) -> &'static str {
        match self {
            Self::Extended => {
                "http://schemas.microsoft.com/office/2011/relationships/commentsExtended"
            }
            Self::Ids => "http://schemas.microsoft.com/office/2016/09/relationships/commentsIds",
            Self::Extensible => {
                "http://schemas.microsoft.com/office/2018/08/relationships/commentsExtensible"
            }
        }
    }
}

#[derive(Debug)]
struct XmlNode {
    namespace: String,
    local: String,
    qualified: String,
    attributes: BTreeMap<(String, String), String>,
    attribute_names: BTreeMap<(String, String), String>,
    parent: Option<usize>,
    span: wml::Span,
    open_end: usize,
    close_start: usize,
    empty: bool,
}
impl XmlNode {
    fn attr(&self, namespace: &str, local: &str) -> Option<&str> {
        self.attributes
            .get(&(namespace.into(), local.into()))
            .map(String::as_str)
    }
    fn word(&self, name: &str) -> bool {
        (self.namespace == super::tables::WML_NAMESPACE
            || self.namespace.as_bytes() == STRICT_WORD_NS)
            && self.local == name
    }
    fn word_attr(&self, name: &str) -> Option<&str> {
        self.attr(&self.namespace, name)
    }
}
fn namespace_name(value: ResolveResult<'_>) -> Result<String, String> {
    match value {
        ResolveResult::Bound(value) => {
            String::from_utf8(value.as_ref().to_vec()).map_err(|e| e.to_string())
        }
        ResolveResult::Unbound => Ok(String::new()),
        ResolveResult::Unknown(prefix) => Err(format!(
            "unknown XML namespace prefix {}",
            String::from_utf8_lossy(&prefix)
        )),
    }
}
fn xml_nodes(xml: &str) -> Result<Vec<XmlNode>, String> {
    let mut reader = NsReader::from_str(xml);
    let mut nodes: Vec<XmlNode> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    loop {
        let start = reader.buffer_position() as usize;
        match reader.read_event().map_err(|e| e.to_string())? {
            event @ (Event::Start(_) | Event::Empty(_)) => {
                let (Event::Start(element) | Event::Empty(element)) = &event else {
                    unreachable!()
                };
                let (namespace, local) = reader.resolver().resolve_element(element.name());
                let mut attributes = BTreeMap::new();
                let mut attribute_names = BTreeMap::new();
                for attr in element.attributes() {
                    let attr = attr.map_err(|e| e.to_string())?;
                    if attr.key.as_ref() == b"xmlns" || attr.key.as_ref().starts_with(b"xmlns:") {
                        continue;
                    }
                    let (namespace, local) = reader.resolver().resolve_attribute(attr.key);
                    let key = (
                        namespace_name(namespace)?,
                        String::from_utf8_lossy(local.as_ref()).into_owned(),
                    );
                    attribute_names.insert(
                        key.clone(),
                        String::from_utf8_lossy(attr.key.as_ref()).into_owned(),
                    );
                    if attributes
                        .insert(
                            key,
                            super::unescaped_value(&attr, reader.decoder())
                                .map_err(|e| e.to_string())?,
                        )
                        .is_some()
                    {
                        return Err(
                            "duplicate namespace-qualified comment metadata attribute".into()
                        );
                    }
                }
                let empty = matches!(event, Event::Empty(_));
                let index = nodes.len();
                nodes.push(XmlNode {
                    namespace: namespace_name(namespace)?,
                    local: String::from_utf8_lossy(local.as_ref()).into_owned(),
                    qualified: String::from_utf8_lossy(element.name().as_ref()).into_owned(),
                    attributes,
                    attribute_names,
                    parent: stack.last().copied(),
                    span: wml::Span {
                        start,
                        end: reader.buffer_position() as usize,
                    },
                    open_end: reader.buffer_position() as usize,
                    close_start: start,
                    empty,
                });
                if !empty {
                    stack.push(index);
                }
            }
            Event::End(_) => {
                let index = stack
                    .pop()
                    .ok_or("comment metadata closes an unopened element")?;
                nodes[index].span.end = reader.buffer_position() as usize;
                nodes[index].close_start = start;
            }
            Event::Eof => {
                if !stack.is_empty()
                    || nodes.iter().filter(|node| node.parent.is_none()).count() != 1
                {
                    return Err("comment metadata must have one complete XML root".into());
                }
                return Ok(nodes);
            }
            _ => (),
        }
    }
}

struct ThreadPart {
    kind: ThreadPartKind,
    path: String,
    nodes: Vec<XmlNode>,
}
fn thread_parts(package: &Package) -> Result<Vec<ThreadPart>, String> {
    let types = xml_nodes(comment_xml(package, "[Content_Types].xml")?)?;
    let rels = package
        .has_part(DOCUMENT_RELS)
        .then(|| comment_xml(package, DOCUMENT_RELS).and_then(xml_nodes))
        .transpose()?
        .unwrap_or_default();
    let mut found = BTreeMap::new();
    for node in &types {
        let Some(content_type) = node.attr("", "ContentType") else {
            continue;
        };
        if !content_type.to_ascii_lowercase().contains("comment")
            || content_type == COMMENTS_CONTENT_TYPE
        {
            continue;
        }
        let kind = ThreadPartKind::ALL
            .into_iter()
            .find(|kind| content_type == kind.content_type())
            .ok_or_else(extension_refusal)?;
        if node.namespace != CONTENT_TYPES || node.local != "Override" {
            return Err(extension_refusal());
        }
        let path = node
            .attr("", "PartName")
            .ok_or_else(extension_refusal)?
            .trim_start_matches('/')
            .to_string();
        if found.insert(kind, path.clone()).is_some() {
            return Err("duplicate comment metadata parts".into());
        }
        let matching: Vec<_> = rels
            .iter()
            .filter(|node| {
                node.namespace == PACKAGE_RELS
                    && node.local == "Relationship"
                    && node.attr("", "Type") == Some(kind.relationship())
            })
            .collect();
        if matching.len() != 1
            || matching[0]
                .attr("", "TargetMode")
                .is_some_and(|mode| mode != "Internal")
            || matching[0]
                .attr("", "Target")
                .map(|target| super::resolve_part_target("word", target))
                .as_deref()
                != Some(path.as_str())
        {
            return Err(format!(
                "comment metadata {path} has missing or ambiguous package relationships"
            ));
        }
    }
    for node in &rels {
        if let Some(rel) = node.attr("", "Type") {
            if extended_relationship(rel) {
                return Err(extension_refusal());
            }
            if let Some(kind) = ThreadPartKind::ALL
                .into_iter()
                .find(|kind| rel == kind.relationship())
            {
                if !found.contains_key(&kind) {
                    return Err("comment metadata relationship has no declared part".into());
                }
            }
        }
    }
    for path in package.part_names() {
        let file = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
        if file.starts_with("comments")
            && file.ends_with(".xml")
            && path != COMMENTS_PART
            && !found.values().any(|known| known == path)
        {
            return Err(extension_refusal());
        }
    }
    found
        .into_iter()
        .map(|(kind, path)| {
            let nodes = xml_nodes(comment_xml(package, &path)?)?;
            if nodes[0].namespace != kind.namespace()
                || nodes[0].local != kind.root()
                || nodes
                    .iter()
                    .filter(|node| node.parent == Some(0))
                    .any(|node| node.namespace != kind.namespace() || node.local != kind.entry())
            {
                return Err(extension_refusal());
            }
            Ok(ThreadPart { kind, path, nodes })
        })
        .collect()
}
fn hex_id(value: &str, durable: bool) -> Result<String, String> {
    let id = u32::from_str_radix(value, 16)
        .map_err(|_| format!("invalid comment hexadecimal id {value:?}"))?;
    let upper: u32 = if durable { 0x7fffffff } else { 0x80000000 };
    if value.len() != 8 || id == 0 || id >= upper {
        return Err(format!(
            "comment hexadecimal id {value:?} is outside the supported Word range"
        ));
    }
    Ok(format!("{id:08X}"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ThreadMetadata {
    pub parent_id: Option<String>,
    pub paragraph_id: Option<String>,
    pub durable_id: Option<String>,
    pub done: bool,
    pub date_utc: Option<String>,
}

/// Validates graph identity before exposing replies; never flattens dangling
/// parents, duplicate identities or cycles into unrelated classic comments.
pub(super) fn read_threads(package: &Package) -> Result<BTreeMap<String, ThreadMetadata>, String> {
    let parts = thread_parts(package)?;
    if !package.has_part(COMMENTS_PART) {
        return if parts.is_empty() {
            Ok(BTreeMap::new())
        } else {
            Err("comment metadata has no comments part".into())
        };
    }
    let xml = comment_xml(package, COMMENTS_PART)?;
    if scan(xml)?.extensions {
        return Err(extension_refusal());
    }
    let nodes = xml_nodes(xml)?;
    let mut result = BTreeMap::new();
    let mut by_para = BTreeMap::new();
    let mut by_durable = BTreeMap::new();
    let mut numeric_ids = std::collections::BTreeSet::new();
    for node in nodes.iter().filter(|node| node.word("comment")) {
        if node.parent != Some(0) {
            return Err("comment definitions must be direct children of comments".into());
        }
        let id = node
            .word_attr("id")
            .ok_or("comment has no namespaced id")?
            .to_string();
        if !numeric_ids.insert(parse_id(&id)?) {
            return Err("duplicate numeric comment ids".into());
        }
        let paragraph = nodes
            .iter()
            .rfind(|p| p.word("p") && p.span.start > node.span.start && p.span.end < node.span.end);
        let paragraph_id = paragraph
            .and_then(|p| p.attr(W14, "paraId"))
            .map(|id| hex_id(id, false))
            .transpose()?;
        if let Some(para_id) = &paragraph_id {
            if by_para.insert(para_id.clone(), id.clone()).is_some() {
                return Err("duplicate last-paragraph comment ids".into());
            }
        }
        result.insert(
            id,
            ThreadMetadata {
                paragraph_id,
                ..Default::default()
            },
        );
    }
    for kind in ThreadPartKind::ALL {
        let Some(part) = parts.iter().find(|part| part.kind == kind) else {
            continue;
        };
        let mut seen = std::collections::BTreeSet::new();
        for entry in part.nodes.iter().filter(|node| node.parent == Some(0)) {
            let supported_attributes: &[&str] = match kind {
                ThreadPartKind::Extended => &["paraId", "paraIdParent", "done"],
                ThreadPartKind::Ids => &["paraId", "durableId"],
                ThreadPartKind::Extensible => &["durableId", "dateUtc", "intelligentPlaceholder"],
            };
            if entry.attributes.keys().any(|(namespace, name)| {
                namespace != kind.namespace() || !supported_attributes.contains(&name.as_str())
            }) {
                return Err(
                    "unsupported comment metadata attributes; preserve the conversation in Word"
                        .into(),
                );
            }
            let key_attr = if kind == ThreadPartKind::Extensible {
                "durableId"
            } else {
                "paraId"
            };
            let key = hex_id(
                entry
                    .attr(kind.namespace(), key_attr)
                    .ok_or("comment metadata has no identity")?,
                kind == ThreadPartKind::Extensible,
            )?;
            if !seen.insert(key.clone()) {
                return Err("duplicate comment metadata identities".into());
            }
            let id = if kind == ThreadPartKind::Extensible {
                by_durable.get(&key)
            } else {
                by_para.get(&key)
            }
            .ok_or("comment metadata refers to a missing comment")?;
            let metadata = result.get_mut(id).expect("indexed comment");
            match kind {
                ThreadPartKind::Extended => {
                    metadata.parent_id = entry
                        .attr(kind.namespace(), "paraIdParent")
                        .map(|parent| {
                            by_para
                                .get(&hex_id(parent, false)?)
                                .cloned()
                                .ok_or_else(|| "reply parent paragraph is missing".to_string())
                        })
                        .transpose()?;
                    metadata.done = match entry.attr(kind.namespace(), "done") {
                        None | Some("0" | "false" | "off") => false,
                        Some("1" | "true" | "on") => true,
                        _ => return Err("invalid comment done state".into()),
                    };
                }
                ThreadPartKind::Ids => {
                    let durable = hex_id(
                        entry
                            .attr(kind.namespace(), "durableId")
                            .ok_or("comment has no durableId")?,
                        true,
                    )?;
                    if by_durable.insert(durable.clone(), id.clone()).is_some() {
                        return Err("duplicate durable comment ids".into());
                    }
                    metadata.durable_id = Some(durable);
                }
                ThreadPartKind::Extensible => {
                    metadata.date_utc = entry.attr(kind.namespace(), "dateUtc").map(str::to_string);
                    if metadata.parent_id.is_some()
                        && entry
                            .attr(kind.namespace(), "intelligentPlaceholder")
                            .is_some()
                    {
                        return Err("reply comments cannot carry intelligentPlaceholder".into());
                    }
                }
            }
        }
    }
    for id in result.keys() {
        let mut seen = std::collections::BTreeSet::new();
        let mut cursor = Some(id.as_str());
        while let Some(current) = cursor {
            if !seen.insert(current) {
                return Err("comment reply graph contains a cycle".into());
            }
            cursor = result
                .get(current)
                .and_then(|entry| entry.parent_id.as_deref());
        }
    }
    Ok(result)
}

pub(super) fn read_comment_paragraphs(
    package: &Package,
) -> Result<BTreeMap<String, Vec<super::DocxParagraph>>, String> {
    if !package.has_part(COMMENTS_PART) {
        return Ok(BTreeMap::new());
    }
    let xml = comment_xml(package, COMMENTS_PART)?;
    let nodes = xml_nodes(xml)?;
    let spans = wml::paragraph_spans(xml)?;
    let mut paragraphs = Vec::new();
    super::parse_paragraph_part(
        xml,
        COMMENTS_PART,
        super::DocxPartKind::Comments,
        &super::relationships_for_part(package, COMMENTS_PART)?,
        &mut paragraphs,
        &mut super::ParseStats::default(),
    )?;
    let mut result = BTreeMap::new();
    for comment in nodes.iter().filter(|node| node.word("comment")) {
        let id = comment
            .word_attr("id")
            .ok_or("comment has no namespaced id")?;
        let retained = spans
            .iter()
            .zip(&paragraphs)
            .filter(|(span, _)| span.start > comment.span.start && span.end < comment.span.end)
            .map(|(_, paragraph)| paragraph.clone())
            .collect();
        result.insert(id.into(), retained);
    }
    Ok(result)
}

fn append_child(xml: &str, fragment: &str) -> Result<String, String> {
    let nodes = xml_nodes(xml)?;
    let root = &nodes[0];
    let mut result = xml.to_string();
    if root.empty {
        result.replace_range(
            root.open_end - 2..root.open_end,
            &format!(">{fragment}</{}>", root.qualified),
        );
    } else {
        result.insert_str(root.close_start, fragment);
    }
    Ok(result)
}
fn set_xml_attribute(
    xml: &str,
    node: &XmlNode,
    namespace: &str,
    local: &str,
    value: &str,
) -> Result<String, String> {
    let mut reader = Reader::from_str(&xml[node.span.start..node.open_end]);
    let event = reader.read_event().map_err(|e| e.to_string())?;
    let (Event::Start(mut element) | Event::Empty(mut element)) = event else {
        return Err("metadata start tag missing".into());
    };
    let qualified = node.attribute_names.get(&(namespace.into(), local.into()));
    let mut attributes = Vec::new();
    for attr in element.attributes() {
        let attr = attr.map_err(|e| e.to_string())?;
        let key = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
        if qualified != Some(&key) {
            attributes.push((
                key,
                super::unescaped_value(&attr, reader.decoder()).map_err(|e| e.to_string())?,
            ));
        }
    }
    let key = if let Some(qualified) = qualified {
        qualified.clone()
    } else {
        let prefix = (0..)
            .map(|n| format!("gwState{n}"))
            .find(|prefix| !xml.contains(&format!("{prefix}:")))
            .expect("finite namespace prefixes");
        attributes.push((format!("xmlns:{prefix}"), namespace.into()));
        format!("{prefix}:{local}")
    };
    attributes.push((key, value.into()));
    element.clear_attributes();
    for (key, value) in &attributes {
        element.push_attribute((key.as_str(), value.as_str()));
    }
    let mut writer = quick_xml::Writer::new(Vec::new());
    writer
        .write_event(if node.empty {
            Event::Empty(element)
        } else {
            Event::Start(element)
        })
        .map_err(|e| e.to_string())?;
    let replacement = String::from_utf8(writer.into_inner()).map_err(|e| e.to_string())?;
    let mut result = xml.to_string();
    result.replace_range(node.span.start..node.open_end, &replacement);
    Ok(result)
}

fn allocate_hex(
    used: &mut std::collections::BTreeSet<String>,
    durable: bool,
) -> Result<String, String> {
    let upper: u32 = if durable { 0x7fffffff } else { 0x80000000 };
    for value in 1..upper {
        let id = format!("{value:08X}");
        if used.insert(id.clone()) {
            return Ok(id);
        }
    }
    Err("comment metadata id space exhausted".into())
}

#[derive(Debug)]
pub(super) struct Reply {
    pub patches: Vec<(String, Vec<u8>)>,
    pub comment_id: String,
    pub parent_id: String,
}

struct CommentAnchor {
    part: String,
    start: Option<wml::Span>,
    end: Option<wml::Span>,
    reference: wml::Span,
    namespace: String,
}

/// Word drops unreferenced reply definitions even when commentsEx contains a
/// parent link. Each reply must retain a story anchor, just like Word's writer.
fn comment_anchor(package: &Package, comment_id: &str) -> Result<CommentAnchor, String> {
    let id = parse_id(comment_id)?;
    let thread_parts = thread_parts(package)?;
    let mut found = None;
    for part in xml_parts(package)? {
        if part == COMMENTS_PART || thread_parts.iter().any(|entry| entry.path == part) {
            continue;
        }
        let xml = comment_xml(package, part)?;
        let markup = scan(xml)?;
        if !markup.markers.iter().any(|(marker, _)| *marker == id) {
            continue;
        }
        if found.is_some() || !super::is_semantic_part(part) || markup.extensions {
            return Err(format!(
                "comment {comment_id} has ambiguous or unsupported story anchors; reply in Word"
            ));
        }
        let nodes = xml_nodes(xml)?;
        let matches = |local| {
            nodes
                .iter()
                .filter(move |node| {
                    node.word(local)
                        && node.word_attr("id").and_then(|value| parse_id(value).ok()) == Some(id)
                })
                .collect::<Vec<_>>()
        };
        let starts = matches("commentRangeStart");
        let ends = matches("commentRangeEnd");
        let references = matches("commentReference");
        let [reference] = references.as_slice() else {
            return Err(format!(
                "comment {comment_id} must have exactly one story reference; reply in Word"
            ));
        };
        reference
            .parent
            .and_then(|parent| nodes.get(parent))
            .filter(|node| node.word("r"))
            .ok_or("comment reference is not in a supported run; reply in Word")?;
        let (start, end) = match (starts.as_slice(), ends.as_slice()) {
            ([], []) => (None, None),
            ([start], [end])
                if start.span.end <= end.span.start && end.span.end <= reference.span.start =>
            {
                (Some(start.span), Some(end.span))
            }
            _ => {
                return Err(format!(
                    "comment {comment_id} has incomplete or ambiguous range markers; reply in Word"
                ))
            }
        };
        found = Some(CommentAnchor {
            part: part.into(),
            start,
            end,
            reference: reference.span,
            namespace: reference.namespace.clone(),
        });
    }
    found.ok_or_else(|| format!("comment {comment_id} has no story reference; reply in Word"))
}

fn reply_anchor_patch(
    package: &Package,
    parent_id: &str,
    reply_id: usize,
) -> Result<(String, Vec<u8>), String> {
    let anchor = comment_anchor(package, parent_id)?;
    let mut xml = comment_xml(package, &anchor.part)?.to_string();
    let namespace = &anchor.namespace;
    // Keep the exact text range even when the reference shares a run with text.
    // Inserting after the whole run would silently capture that trailing text.
    xml.insert_str(
        anchor.reference.end,
        &format!(r#"<w:commentReference xmlns:w="{namespace}" w:id="{reply_id}"/>"#),
    );
    if let Some(end) = anchor.end {
        xml.insert_str(
            end.end,
            &format!(r#"<w:commentRangeEnd xmlns:w="{namespace}" w:id="{reply_id}"/>"#),
        );
    }
    if let Some(start) = anchor.start {
        xml.insert_str(
            start.end,
            &format!(r#"<w:commentRangeStart xmlns:w="{namespace}" w:id="{reply_id}"/>"#),
        );
    }
    Ok((anchor.part, xml.into_bytes()))
}

/// Why replies and resolve/reopen refuse a document that is not in Word
/// 2013+ format. Every other error `require_modern_comment_format` returns
/// is a part it could not read, not this refusal.
pub(super) const LEGACY_COMMENT_FORMAT_REFUSAL: &str = "Native comment replies and resolve/reopen require Word 2013 or newer document format (compatibility mode 15). Open the document in Word, use Save As with compatibility with previous versions turned off, then reopen it in GlassDocx.";

pub(super) fn require_modern_comment_format(package: &Package) -> Result<(), String> {
    // MS-DOCX 2.3.5: absent compatibilityMode means 12, and 14 explicitly
    // excludes commentsEx. Word can display done then discard it on Save As.
    // Imported documents are never implicitly upgraded: mode also affects layout.
    let refusal = || LEGACY_COMMENT_FORMAT_REFUSAL.to_string();
    let Some(_) = package.part(DOCUMENT_RELS) else {
        return Err(refusal());
    };
    let relations = xml_nodes(comment_xml(package, DOCUMENT_RELS)?)?;
    if relations[0].namespace != PACKAGE_RELS || relations[0].local != "Relationships" {
        return Err(refusal());
    }
    let settings: Vec<_> = relations
        .iter()
        .filter(|node| {
            node.parent == Some(0)
                && node.namespace == PACKAGE_RELS
                && node.local == "Relationship"
                && matches!(node.attr("", "Type"), Some("http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" | "http://purl.oclc.org/ooxml/officeDocument/relationships/settings"))
        })
        .collect();
    if settings.len() != 1
        || settings[0]
            .attr("", "TargetMode")
            .is_some_and(|mode| mode != "Internal")
    {
        return Err(refusal());
    }
    let path =
        super::resolve_part_target("word", settings[0].attr("", "Target").ok_or_else(refusal)?);
    if !package.has_part(&path) {
        return Err(refusal());
    }
    let nodes = xml_nodes(comment_xml(package, &path)?)?;
    if !nodes[0].word("settings") {
        return Err(refusal());
    }
    let compat: Vec<_> = nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| {
            node.parent == Some(0) && node.word("compat") && node.namespace == nodes[0].namespace
        })
        .map(|(index, _)| index)
        .collect();
    if compat.len() != 1 {
        return Err(refusal());
    }
    let modes: Vec<_> = nodes
        .iter()
        .filter(|node| {
            node.parent == Some(compat[0])
                && node.word("compatSetting")
                && node.namespace == nodes[0].namespace
                && node.word_attr("name") == Some("compatibilityMode")
                && node.word_attr("uri") == Some("http://schemas.microsoft.com/office/word")
        })
        .collect();
    if modes.len() != 1 || modes[0].word_attr("val") != Some("15") {
        return Err(refusal());
    }
    Ok(())
}

/// Caller supplies the transaction-reserved decimal comment id and actor.
/// Existing metadata entries are spliced, never rebuilt. New comments are
/// full graph members anchored to the same story range as their parent.
pub(super) fn plan_reply(
    package: &Package,
    parent_id: &str,
    reply_id: usize,
    actor: &wml::Actor<'_>,
    text: &str,
) -> Result<Reply, String> {
    require_modern_comment_format(package)?;
    let metadata = read_threads(package)?;
    if !metadata.contains_key(parent_id) {
        return Err(format!("reply parent comment {parent_id:?} does not exist"));
    }
    let mut conversation = parent_id;
    while let Some(parent) = metadata[conversation].parent_id.as_deref() {
        conversation = parent;
    }
    if metadata[conversation].done {
        return Err(format!(
            "reopen conversation {conversation} before replying"
        ));
    }
    if metadata
        .keys()
        .any(|id| parse_id(id).ok() == i64::try_from(reply_id).ok())
    {
        return Err("reply comment id is already in use".into());
    }
    let anchor_patch = reply_anchor_patch(package, parent_id, reply_id)?;
    let original = comment_xml(package, COMMENTS_PART)?;
    if scan(original)?.extensions {
        return Err(extension_refusal());
    }
    let mut comments = original.to_string();
    let mut para_ids: std::collections::BTreeSet<String> = xml_nodes(&comments)?
        .iter()
        .filter_map(|node| node.attr(W14, "paraId"))
        .map(|id| hex_id(id, false))
        .collect::<Result<_, _>>()?;
    let paragraph_id = allocate_hex(&mut para_ids, false)?;
    let date = actor
        .date
        .map(|value| format!(r#" w:date="{}""#, wml::escape_text(value)))
        .unwrap_or_default();
    let word_ns = xml_nodes(original)?[0].namespace.clone();
    let fragment = format!(
        r#"<w:comment xmlns:w="{word_ns}" xmlns:w14="{W14}" w:id="{reply_id}" w:author="{}"{date}><w:p w14:paraId="{paragraph_id}">{}</w:p></w:comment>"#,
        wml::escape_text(actor.author),
        wml::run_xml(text, None, "t")
    );
    comments = append_child(&comments, &fragment)?;
    let mut metadata = metadata;
    metadata.insert(
        reply_id.to_string(),
        ThreadMetadata {
            parent_id: Some(parent_id.into()),
            paragraph_id: Some(paragraph_id.clone()),
            ..Default::default()
        },
    );
    let mut patches = complete_graph(package, comments, metadata)?;
    patches.push(anchor_patch);
    Ok(Reply {
        patches,
        comment_id: reply_id.to_string(),
        parent_id: parent_id.into(),
    })
}

fn complete_graph(
    package: &Package,
    mut comments: String,
    mut metadata: BTreeMap<String, ThreadMetadata>,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let parts = thread_parts(package)?;
    // Legacy w:date is treated as local time by current Word when dateUtc is
    // absent. Populate UTC metadata consistently for both parents and replies.
    let utc_dates: BTreeMap<String, String> = xml_nodes(&comments)?
        .iter()
        .filter(|node| node.word("comment"))
        .filter_map(|node| {
            Some((
                node.word_attr("id")?.to_string(),
                node.word_attr("date")?.to_string(),
            ))
        })
        .filter(|(_, date)| date.ends_with('Z'))
        .collect();
    let mut para_ids: std::collections::BTreeSet<String> = xml_nodes(&comments)?
        .iter()
        .filter_map(|node| node.attr(W14, "paraId"))
        .map(|id| hex_id(id, false))
        .collect::<Result<_, _>>()?;
    let mut durable_ids: std::collections::BTreeSet<String> = metadata
        .values()
        .filter_map(|entry| entry.durable_id.clone())
        .collect();
    // Add ids only where absent; declaration lives on the changed paragraph
    // under an unused prefix, so existing qualified attributes keep meaning.
    for (id, entry) in &mut metadata {
        if entry.paragraph_id.is_some() {
            continue;
        }
        let nodes = xml_nodes(&comments)?;
        let comment = nodes
            .iter()
            .find(|node| node.word("comment") && node.word_attr("id") == Some(id.as_str()))
            .ok_or("missing comment while allocating paragraph id")?;
        let paragraph = nodes
            .iter()
            .rfind(|node| {
                node.word("p")
                    && node.span.start > comment.span.start
                    && node.span.end < comment.span.end
            })
            .ok_or("reply parent comment has no paragraph")?;
        let allocated = allocate_hex(&mut para_ids, false)?;
        let mut suffix = 0;
        let prefix = loop {
            let prefix = format!("gwThread{suffix}");
            if !comments.contains(&format!("{prefix}:")) {
                break prefix;
            }
            suffix += 1;
        };
        let insertion = paragraph.open_end - if paragraph.empty { 2 } else { 1 };
        comments.insert_str(
            insertion,
            &format!(r#" xmlns:{prefix}="{W14}" {prefix}:paraId="{allocated}""#),
        );
        entry.paragraph_id = Some(allocated);
    }
    for entry in metadata.values_mut() {
        if entry.durable_id.is_none() {
            entry.durable_id = Some(allocate_hex(&mut durable_ids, true)?);
        }
    }
    let mut patches = BTreeMap::from([(COMMENTS_PART.to_string(), comments)]);
    let mut rels = package.part(DOCUMENT_RELS).map(|_| comment_xml(package, DOCUMENT_RELS)).transpose()?.unwrap_or(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#).to_string();
    let mut content_types = comment_xml(package, "[Content_Types].xml")?.to_string();
    for kind in ThreadPartKind::ALL {
        let existing = parts.iter().find(|part| part.kind == kind);
        let path = existing
            .map(|part| part.path.as_str())
            .unwrap_or(kind.path());
        let mut xml = existing
            .map(|part| comment_xml(package, &part.path))
            .transpose()?
            .map(str::to_string)
            .unwrap_or_else(|| format!(r#"<g:{} xmlns:g="{}"/>"#, kind.root(), kind.namespace()));
        for (id, entry) in &metadata {
            let known = existing.is_some_and(|part| {
                part.nodes
                    .iter()
                    .filter(|node| node.parent == Some(0))
                    .any(|node| {
                        let (attribute, expected) = if kind == ThreadPartKind::Extensible {
                            ("durableId", entry.durable_id.as_deref())
                        } else {
                            ("paraId", entry.paragraph_id.as_deref())
                        };
                        node.attr(kind.namespace(), attribute)
                            .and_then(|value| {
                                hex_id(value, kind == ThreadPartKind::Extensible).ok()
                            })
                            .as_deref()
                            == expected
                    })
            });
            if known {
                if kind == ThreadPartKind::Extensible {
                    let nodes = xml_nodes(&xml)?;
                    if let Some(node) = nodes.iter().find(|node| {
                        node.parent == Some(0)
                            && node
                                .attr(kind.namespace(), "durableId")
                                .and_then(|value| hex_id(value, true).ok())
                                .as_ref()
                                == entry.durable_id.as_ref()
                    }) {
                        if node.attr(kind.namespace(), "dateUtc").is_none() {
                            if let Some(date) = utc_dates.get(id) {
                                xml = set_xml_attribute(
                                    &xml,
                                    node,
                                    kind.namespace(),
                                    "dateUtc",
                                    date,
                                )?;
                            }
                        }
                    }
                }
                if kind == ThreadPartKind::Extended {
                    let nodes = xml_nodes(&xml)?;
                    if let Some(node) = nodes.iter().find(|node| {
                        node.parent == Some(0)
                            && node
                                .attr(kind.namespace(), "paraId")
                                .and_then(|value| hex_id(value, false).ok())
                                .as_ref()
                                == entry.paragraph_id.as_ref()
                    }) {
                        let old_done = matches!(
                            node.attr(kind.namespace(), "done"),
                            Some("1" | "true" | "on")
                        );
                        if old_done != entry.done {
                            xml = set_xml_attribute(
                                &xml,
                                node,
                                kind.namespace(),
                                "done",
                                if entry.done { "1" } else { "0" },
                            )?;
                        }
                    }
                }
                continue;
            }
            let attributes = match kind {
                ThreadPartKind::Extended => {
                    let parent = entry
                        .parent_id
                        .as_ref()
                        .and_then(|parent| metadata.get(parent))
                        .and_then(|parent| parent.paragraph_id.as_ref())
                        .map(|para| format!(r#" g:paraIdParent="{para}""#))
                        .unwrap_or_default();
                    format!(
                        r#"g:paraId="{}"{parent} g:done="{}""#,
                        entry.paragraph_id.as_deref().expect("assigned paragraph"),
                        u8::from(entry.done)
                    )
                }
                ThreadPartKind::Ids => format!(
                    r#"g:paraId="{}" g:durableId="{}""#,
                    entry.paragraph_id.as_deref().expect("assigned paragraph"),
                    entry.durable_id.as_deref().expect("assigned durable id")
                ),
                ThreadPartKind::Extensible => {
                    let date = utc_dates
                        .get(id)
                        .map(|date| format!(r#" g:dateUtc="{}""#, wml::escape_text(date)))
                        .unwrap_or_default();
                    format!(
                        r#"g:durableId="{}"{date}"#,
                        entry.durable_id.as_deref().expect("assigned durable id")
                    )
                }
            };
            xml = append_child(
                &xml,
                &format!(
                    r#"<g:{} xmlns:g="{}" {attributes}/>"#,
                    kind.entry(),
                    kind.namespace()
                ),
            )?;
        }
        patches.insert(path.into(), xml);
        if existing.is_none() {
            let ids: std::collections::BTreeSet<String> = xml_nodes(&rels)?
                .iter()
                .filter_map(|node| node.attr("", "Id").map(str::to_string))
                .collect();
            let rel_id = (1..)
                .map(|n| format!("rIdGlassComment{n}"))
                .find(|id| !ids.contains(id))
                .expect("finite relationship ids");
            rels = append_child(
                &rels,
                &format!(
                    r#"<Relationship xmlns="{PACKAGE_RELS}" Id="{rel_id}" Type="{}" Target="{}"/>"#,
                    kind.relationship(),
                    path.trim_start_matches("word/")
                ),
            )?;
            content_types = append_child(
                &content_types,
                &format!(
                    r#"<Override xmlns="{CONTENT_TYPES}" PartName="/{path}" ContentType="{}"/>"#,
                    kind.content_type()
                ),
            )?;
        }
    }
    if package.part(DOCUMENT_RELS) != Some(rels.as_bytes()) {
        patches.insert(DOCUMENT_RELS.into(), rels);
    }
    if package.part("[Content_Types].xml") != Some(content_types.as_bytes()) {
        patches.insert("[Content_Types].xml".into(), content_types);
    }
    Ok(patches
        .into_iter()
        .filter(|(path, xml)| package.part(path) != Some(xml.as_bytes()))
        .map(|(path, xml)| (path, xml.into_bytes()))
        .collect())
}

fn conversation_members(
    metadata: &BTreeMap<String, ThreadMetadata>,
    root: &str,
) -> Result<Vec<String>, String> {
    let entry = metadata
        .get(root)
        .ok_or("comment to resolve does not exist")?;
    if let Some(parent) = &entry.parent_id {
        return Err(format!(
            "comment {root} is a reply to {parent}; resolve or reopen the root conversation"
        ));
    }
    let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, entry) in metadata {
        if let Some(parent) = entry.parent_id.as_deref() {
            children.entry(parent).or_default().push(id);
        }
    }
    let mut pending = vec![root];
    let mut members = Vec::new();
    while let Some(id) = pending.pop() {
        members.push(id.to_string());
        pending.extend(children.get(id).into_iter().flatten().copied());
    }
    Ok(members)
}

/// Word's native writer gives every conversation member a consistent done flag.
/// Resolve/reopen the conversation while retaining all individual identities.
pub(super) fn plan_set_resolved(
    package: &Package,
    comment_id: &str,
    resolved: bool,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    require_modern_comment_format(package)?;
    let mut metadata = read_threads(package)?;
    for id in conversation_members(&metadata, comment_id)? {
        metadata.get_mut(&id).expect("validated member").done = resolved;
    }
    let comments = comment_xml(package, COMMENTS_PART)?;
    if scan(comments)?.extensions {
        return Err(extension_refusal());
    }
    complete_graph(package, comments.into(), metadata)
}

pub(super) fn verify_resolved(
    package: &Package,
    comment_id: &str,
    resolved: bool,
) -> Result<(), String> {
    require_modern_comment_format(package)?;
    let metadata = read_threads(package)?;
    for id in conversation_members(&metadata, comment_id)? {
        if metadata[&id].done != resolved {
            return Err(format!(
                "comment {id} resolution state differs from its conversation"
            ));
        }
    }
    Ok(())
}

pub(super) fn verify_reply(
    package: &Package,
    comment_id: &str,
    parent_id: &str,
    text: &str,
) -> Result<(), String> {
    require_modern_comment_format(package)?;
    let graph = read_threads(package)?;
    let reply = graph
        .get(comment_id)
        .ok_or("saved reply comment is missing")?;
    if reply.parent_id.as_deref() != Some(parent_id)
        || reply.paragraph_id.is_none()
        || reply.durable_id.is_none()
    {
        return Err("saved reply is missing its parent/paragraph/durable identity".into());
    }
    let parent_anchor = comment_anchor(package, parent_id)?;
    let reply_anchor = comment_anchor(package, comment_id)?;
    if parent_anchor.part != reply_anchor.part
        || parent_anchor.start.is_some() != reply_anchor.start.is_some()
        || reply_anchor.reference.start <= parent_anchor.reference.start
    {
        return Err("saved reply is missing its parent's story anchor".into());
    }
    let comments = super::parse_comments(
        package
            .part(COMMENTS_PART)
            .ok_or("saved comments part missing")?,
    )?;
    if !comments
        .iter()
        .any(|comment| comment.id == comment_id && comment.text == text)
    {
        return Err("saved reply text differs from the requested text".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_docx::{
        package::{save_patched, PartPatches},
        unbound, DocxDocument, DocxOperation, DocxTransaction,
    };

    fn corpus(name: &str) -> DocxDocument {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/docx")
            .join(name);
        DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
    }

    fn transaction(document: &DocxDocument, edits: Vec<DocxOperation>) -> DocxTransaction {
        DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: false,
            author: Some("Comment reviewer".into()),
            date: Some("2026-09-18T00:00:00Z".into()),
            edits,
        }
    }

    fn delete(comment_id: &str) -> DocxOperation {
        DocxOperation::DeleteComment {
            comment_id: comment_id.into(),
        }
    }

    fn patched(document: &DocxDocument, patches: &[(&str, String)]) -> DocxDocument {
        let patches: PartPatches = patches
            .iter()
            .map(|(name, xml)| (name.to_string(), Some(xml.as_bytes().to_vec())))
            .collect();
        DocxDocument::open(save_patched(document.source_bytes(), &patches).unwrap()).unwrap()
    }

    #[test]
    fn delete_comment_corpus_preserves_other_comments_text_and_unrelated_parts() {
        for filename in ["report.docx", "report.docm", "review.docx"] {
            let document = corpus(filename);
            let anchor = document
                .descriptor()
                .paragraphs
                .iter()
                .find(|paragraph| {
                    paragraph.anchor.part == "word/document.xml" && paragraph.comment_ids.is_empty()
                })
                .unwrap()
                .anchor
                .clone();
            let (document, _) = document
                .apply(&transaction(
                    &document,
                    vec![DocxOperation::AddComment {
                        anchor,
                        text: "Keep this independent comment.".into(),
                    }],
                ))
                .unwrap();
            let selected = &document.descriptor().comments[0].id;
            let before = document.package().unwrap();
            assert!(
                verify_deleted(&before, selected).is_err(),
                "the post-save absence check must detect an untouched source"
            );
            let (edited, receipt) = document
                .apply(&transaction(&document, vec![delete(selected)]))
                .unwrap();
            assert!(receipt.verification.passed, "{filename}: {receipt:?}");
            assert!(receipt.base_revision_guarded);
            assert!(receipt.preservation.untouched_parts_byte_identical);
            assert_eq!(
                receipt.preservation.parts_patched,
                [COMMENTS_PART, "word/document.xml"]
            );
            // Comment-part paragraph ordinals shift when an earlier definition
            // is deleted; stable identity and attributed content must not.
            let mut expected_comments = document.descriptor().comments[1..].to_vec();
            for (expected, actual) in expected_comments
                .iter_mut()
                .zip(&edited.descriptor().comments)
            {
                for (expected, actual) in expected.paragraphs.iter_mut().zip(&actual.paragraphs) {
                    expected.ordinal = actual.ordinal;
                }
            }
            assert_eq!(edited.descriptor().comments, expected_comments);
            let after = edited.package().unwrap();
            verify_deleted(&after, selected).unwrap();
            for name in before.part_names() {
                if name != COMMENTS_PART && name != "word/document.xml" {
                    assert_eq!(before.part(name), after.part(name), "{filename}: {name}");
                }
            }
            assert_eq!(
                document.descriptor().paragraphs.len(),
                edited.descriptor().paragraphs.len()
            );
            for (before, after) in document
                .descriptor()
                .paragraphs
                .iter()
                .zip(&edited.descriptor().paragraphs)
            {
                assert_eq!(before.text, after.text);
                assert_eq!(unbound(&before.anchor), unbound(&after.anchor));
                assert_eq!(
                    after.comment_ids,
                    before
                        .comment_ids
                        .iter()
                        .filter(|id| *id != selected)
                        .cloned()
                        .collect::<Vec<_>>()
                );
            }
            let remaining = &edited.descriptor().comments[0].id;
            let (last_deleted, last_receipt) = edited
                .apply(&transaction(&edited, vec![delete(remaining)]))
                .unwrap();
            assert!(last_receipt.verification.passed);
            assert!(last_deleted.descriptor().comments.is_empty());
            assert!(last_deleted.package().unwrap().has_part(COMMENTS_PART));
        }
    }

    #[test]
    fn delete_comment_removes_cross_story_marks_but_keeps_shared_run_text_and_other_ids() {
        let document = corpus("report.docx");
        let package = document.package().unwrap();
        let original = package.xml("word/header1.xml").unwrap();
        let marked = original.replacen("</w:p>", r#"<w:commentRangeStart w:id="0"/><w:r><w:commentReference w:id="0"></w:commentReference><w:t>Keep me</w:t></w:r><w:commentRangeEnd w:id="+0"/><w:commentRangeStart w:id="44"/></w:p>"#, 1);
        let document = patched(&document, &[("word/header1.xml", marked.clone())]);
        let (edited, receipt) = document
            .apply(&transaction(&document, vec![delete("0")]))
            .unwrap();
        assert!(receipt.verification.passed);
        assert!(receipt
            .preservation
            .parts_patched
            .contains(&"word/header1.xml".into()));
        assert_eq!(
            edited.package().unwrap().xml("word/header1.xml").unwrap(),
            marked
                .replace(r#"<w:commentRangeStart w:id="0"/>"#, "")
                .replace(r#"<w:commentReference w:id="0"></w:commentReference>"#, "")
                .replace(r#"<w:commentRangeEnd w:id="+0"/>"#, "")
        );
    }

    #[test]
    fn delete_comment_uses_namespaces_and_retains_overlapping_other_comment_marks() {
        let xml = format!(
            r#"<d:document xmlns:d="{}" xmlns:x="urn:unrelated"><d:body><d:p><d:commentRangeStart d:id="0"/><d:commentRangeStart d:id="1"/><d:r><d:t>Both ranges</d:t><d:commentReference d:id="0"/></d:r><d:commentRangeEnd d:id="0"/><d:commentRangeEnd d:id="1"/><x:commentReference x:id="0"/></d:p></d:body></d:document>"#,
            super::super::tables::WML_NAMESPACE
        );
        let markup = scan(&xml).unwrap();
        let spans = markup
            .markers
            .into_iter()
            .filter_map(|(id, span)| (id == 0).then_some(span))
            .collect();
        assert_eq!(
            remove_spans(&xml, spans),
            xml.replace(r#"<d:commentRangeStart d:id="0"/>"#, "")
                .replace(r#"<d:commentRangeEnd d:id="0"/>"#, "")
                .replace(r#"<d:commentReference d:id="0"/>"#, "")
        );
    }

    #[test]
    fn delete_comment_unblocks_review_and_paragraph_deletion_in_one_transaction() {
        let document = corpus("review.docx");
        let (_, receipt) = document
            .apply(&transaction(
                &document,
                vec![
                    delete("0"),
                    DocxOperation::AcceptChanges {
                        scope: None,
                        by_author: None,
                    },
                ],
            ))
            .unwrap();
        assert!(receipt.verification.passed, "{receipt:?}");
        assert_eq!(receipt.verification.structure.comment_count, 0);
        assert_eq!(receipt.verification.structure.tracked_change_count, 0);

        let document = corpus("report.docx");
        let anchor = document
            .descriptor()
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.comment_ids.contains(&"0".to_string()))
            .unwrap()
            .anchor
            .clone();
        let (_, receipt) = document
            .apply(&transaction(
                &document,
                vec![delete("0"), DocxOperation::DeleteParagraph { anchor }],
            ))
            .unwrap();
        assert!(receipt.verification.passed, "{receipt:?}");
    }

    #[test]
    fn delete_comment_after_review_keeps_prior_comment_text_expectations_aligned() {
        let document = corpus("report.docx");
        let (_, receipt) = document
            .apply(&transaction(
                &document,
                vec![
                    DocxOperation::AcceptChanges {
                        scope: None,
                        by_author: None,
                    },
                    delete("0"),
                ],
            ))
            .unwrap();
        assert!(receipt.verification.passed, "{receipt:?}");
    }

    #[test]
    fn delete_comment_then_add_reserves_source_ids_and_replays_deterministically() {
        let document = corpus("report.docx");
        let package = document.package().unwrap();
        let document = patched(
            &document,
            &[
                (
                    COMMENTS_PART,
                    package
                        .xml(COMMENTS_PART)
                        .unwrap()
                        .replace("w:id=\"0\"", "w:id=\"10000\""),
                ),
                (
                    "word/document.xml",
                    package
                        .xml("word/document.xml")
                        .unwrap()
                        .replace("w:id=\"0\"", "w:id=\"10000\""),
                ),
            ],
        );
        let anchor = document.descriptor().paragraphs[0].anchor.clone();
        let edits = transaction(
            &document,
            vec![
                delete("10000"),
                DocxOperation::AddComment {
                    anchor,
                    text: "Replacement comment".into(),
                },
            ],
        );
        let (edited, receipt) = document.apply(&edits).unwrap();
        assert!(receipt.verification.passed, "{receipt:?}");
        assert_eq!(edited.descriptor().comments[0].id, "10001");
        assert_eq!(edited.descriptor().comments[0].text, "Replacement comment");
        let (replayed, replay_receipt) = document.apply(&edits).unwrap();
        assert_eq!(edited.source_bytes(), replayed.source_bytes());
        assert_eq!(receipt, replay_receipt);
    }

    #[test]
    fn delete_comment_refuses_missing_duplicate_or_extended_comment_graphs() {
        let document = corpus("report.docx");
        let original = document.source_bytes().to_vec();
        assert!(document
            .apply(&transaction(&document, vec![delete("9000")]))
            .unwrap_err()
            .contains("exactly one"));
        assert!(document
            .apply(&transaction(&document, vec![delete("")]))
            .unwrap_err()
            .contains("integer"));
        let package = document.package().unwrap();
        let comments = package.xml(COMMENTS_PART).unwrap();
        let duplicate = comments.replace(
            "</w:comments>",
            r#"<w:comment w:id="+0"><w:p/></w:comment></w:comments>"#,
        );
        let duplicates = patched(&document, &[(COMMENTS_PART, duplicate)]);
        assert!(duplicates
            .apply(&transaction(&duplicates, vec![delete("0")]))
            .unwrap_err()
            .contains("exactly one"));
        for patches in [
            vec![("word/commentsExtended.xml", r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"/>"#.into())],
            vec![("word/_rels/document.xml.rels", package.xml("word/_rels/document.xml.rels").unwrap().replace("</Relationships>", r#"<Relationship Id="rExt" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="renamed.xml"/></Relationships>"#))],
            vec![("[Content_Types].xml", package.xml("[Content_Types].xml").unwrap().replace("</Types>", r#"<Override PartName="/word/renamed.xml" ContentType="application/vnd.ms-word.commentsIds+xml"/></Types>"#))],
            vec![(COMMENTS_PART, comments.replace("<w:comment ", "<w:comment xmlns:ext=\"urn:thread\" ext:parentId=\"8\" "))],
        ] {
            let extended = patched(&document, &patches);
            assert!(extended.descriptor().comment_thread_warning.is_some());
            let error = extended.apply(&transaction(&extended, vec![delete("0")])).unwrap_err();
            assert!(error.contains("threaded or extended") || error.contains("comment metadata"), "{error}");
        }
        assert_eq!(document.source_bytes(), original);
    }

    #[test]
    fn delete_comment_refuses_linked_content_and_unsupported_anchor_parts() {
        let document = corpus("report.docx");
        let package = document.package().unwrap();
        let comments = package.xml(COMMENTS_PART).unwrap();
        for linked in [
            r#"<w:bookmarkStart w:id="9" w:name="outside"/>"#,
            r#"<w:r><w:footnoteReference w:id="3"/></w:r>"#,
            r#"<w:commentRangeStart w:id="4"/>"#,
        ] {
            let linked = patched(
                &document,
                &[(
                    COMMENTS_PART,
                    comments.replacen("<w:p>", &format!("<w:p>{linked}"), 1),
                )],
            );
            assert!(linked
                .apply(&transaction(&linked, vec![delete("0")]))
                .unwrap_err()
                .contains("linked anchors"));
        }
        let unsupported = patched(
            &document,
            &[(
                "word/glossary/document.xml",
                format!(
                    r#"<w:document xmlns:w="{}"><w:body><w:p><w:r><w:commentReference w:id="0"/></w:r></w:p></w:body></w:document>"#,
                    super::super::tables::WML_NAMESPACE
                ),
            )],
        );
        assert!(unsupported
            .apply(&transaction(&unsupported, vec![delete("0")]))
            .unwrap_err()
            .contains("unsupported part"));
    }

    #[test]
    fn delete_comment_detects_renamed_xml_stories_and_refuses_utf16_before_saving() {
        let document = corpus("report.docx");
        let package = document.package().unwrap();
        let xml = format!(
            r#"<w:hdr xmlns:w="{}"><w:p><w:r><w:commentReference w:id="0"/></w:r></w:p></w:hdr>"#,
            super::super::tables::WML_NAMESPACE
        );
        for name in ["word/header1.XML", "word/renamed.bin"] {
            let content_types = package.xml("[Content_Types].xml").unwrap().replace("</Types>", &format!(r#"<Override PartName="/{name}" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#));
            let renamed = patched(
                &document,
                &[
                    (name, xml.clone()),
                    ("[Content_Types].xml", content_types.clone()),
                ],
            );
            assert!(renamed
                .apply(&transaction(&renamed, vec![delete("0")]))
                .unwrap_err()
                .contains("unsupported part"));
            assert!(verify_deleted(&renamed.package().unwrap(), "0").is_err());
            let bytes: Vec<_> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let patches = PartPatches::from([
                (name.to_string(), Some(bytes)),
                (
                    "[Content_Types].xml".into(),
                    Some(content_types.into_bytes()),
                ),
            ]);
            let utf16 =
                DocxDocument::open(save_patched(document.source_bytes(), &patches).unwrap())
                    .unwrap();
            assert!(utf16
                .apply(&transaction(&utf16, vec![delete("0")]))
                .unwrap_err()
                .contains("UTF-8 XML"));
        }
    }

    #[test]
    fn delete_comment_wire_refuses_camel_case_and_unknown_fields() {
        assert!(serde_json::from_str::<DocxOperation>(
            r#"{"op":"delete_comment","comment_id":"0"}"#
        )
        .is_ok());
        assert!(serde_json::from_str::<DocxOperation>(
            r#"{"op":"delete_comment","commentId":"0"}"#
        )
        .is_err());
    }
    fn with_thread_patches(
        document: &DocxDocument,
        patches: Vec<(String, Vec<u8>)>,
    ) -> DocxDocument {
        let patches: PartPatches = patches
            .into_iter()
            .map(|(path, bytes)| (path, Some(bytes)))
            .collect();
        DocxDocument::open(save_patched(document.source_bytes(), &patches).unwrap()).unwrap()
    }
    const REPLY_ACTOR: wml::Actor<'static> = wml::Actor {
        author: "Reviewer & colleague",
        date: Some("2026-09-18T12:34:56Z"),
    };

    // Thread tests explicitly opt into the modern format; legacy fixtures stay
    // untouched for the refusal and classic-comment preservation regressions.
    fn modern_corpus(name: &str) -> DocxDocument {
        let source = corpus(name);
        let settings = source.package().unwrap().xml("word/settings.xml").unwrap()
            .replace(r#"w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="14""#,
                     r#"w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15""#);
        patched(&source, &[("word/settings.xml", settings)])
    }

    #[test]
    fn native_thread_edits_refuse_legacy_format_without_upgrading_imported_settings() {
        let source = corpus("report.docx");
        let package = source.package().unwrap();
        let original_settings = package.part("word/settings.xml").unwrap().to_vec();
        assert!(read_threads(&package).is_ok());
        // The same gate, listed before any edit; a modern copy lists nothing.
        let legacy = |document: &DocxDocument| {
            document
                .descriptor()
                .limitations
                .iter()
                .find(|limitation| {
                    limitation.code == super::super::DocxLimitationCode::LegacyCommentCompatibility
                })
                .map(|limitation| limitation.detail.clone())
        };
        let listed =
            legacy(&source).expect("a mode 14 document lists the comment-format limitation");
        assert_eq!(legacy(&modern_corpus("report.docx")), None);
        for edit in [
            DocxOperation::ReplyComment {
                parent_id: "0".into(),
                text: "Reply".into(),
            },
            DocxOperation::SetCommentResolved {
                comment_id: "0".into(),
                resolved: true,
            },
            DocxOperation::SetCommentResolved {
                comment_id: "0".into(),
                resolved: false,
            },
        ] {
            let error = source.apply(&transaction(&source, vec![edit])).unwrap_err();
            assert!(error.contains("Save As"), "{error}");
            assert!(error.contains("compatibility mode 15"), "{error}");
            assert!(error.ends_with(&listed), "{error}");
        }
        let (deleted, _) = source
            .apply(&transaction(&source, vec![delete("0")]))
            .unwrap();
        assert_eq!(
            deleted
                .package()
                .unwrap()
                .part("word/settings.xml")
                .unwrap(),
            original_settings
        );
        let anchor = source.descriptor().paragraphs[0].anchor.clone();
        let (commented, _) = source
            .apply(&transaction(
                &source,
                vec![DocxOperation::AddComment {
                    anchor,
                    text: "A classic comment still works.".into(),
                }],
            ))
            .unwrap();
        assert_eq!(
            commented
                .package()
                .unwrap()
                .part("word/settings.xml")
                .unwrap(),
            original_settings
        );
    }

    #[test]
    fn compatibility_guard_follows_settings_relationship_and_qualified_mode() {
        let source = corpus("report.docx");
        let namespace = super::super::tables::WML_NAMESPACE;
        let setting = r#"<w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/>"#;
        let settings = |inside: &str| {
            format!(
                r#"<w:settings xmlns:w="{namespace}"><w:compat>{inside}</w:compat></w:settings>"#
            )
        };
        for invalid in [
            String::new(),
            setting.replace("val=\"15\"", "val=\"14\""),
            setting.replace("val=\"15\"", "val=\"16\""),
            setting.replace("w:val=", "val="),
            setting.replace(
                "<w:compatSetting",
                "<w:compatSetting xmlns:w=\"http://purl.oclc.org/ooxml/wordprocessingml/main\"",
            ),
            setting.replace(
                "w:compatSetting",
                "foreign:compatSetting xmlns:foreign=\"urn:other\"",
            ),
            format!("{setting}{setting}"),
        ] {
            let broken = patched(&source, &[("word/settings.xml", settings(&invalid))]);
            assert!(
                require_modern_comment_format(&broken.package().unwrap()).is_err(),
                "{invalid}"
            );
        }
        let renamed = settings(setting)
            .replace("xmlns:w=", "xmlns:word=")
            .replace("w:", "word:");
        let modern = patched(&source, &[("word/settings.xml", renamed)]);
        require_modern_comment_format(&modern.package().unwrap()).unwrap();
        let package = source.package().unwrap();
        let moved = patched(
            &source,
            &[
                ("word/modern-settings.xml", settings(setting)),
                (
                    DOCUMENT_RELS,
                    package
                        .xml(DOCUMENT_RELS)
                        .unwrap()
                        .replace("Target=\"settings.xml\"", "Target=\"modern-settings.xml\""),
                ),
            ],
        );
        require_modern_comment_format(&moved.package().unwrap()).unwrap();
        let external = patched(
            &modern,
            &[(
                DOCUMENT_RELS,
                package.xml(DOCUMENT_RELS).unwrap().replace(
                    "Target=\"settings.xml\"",
                    "Target=\"settings.xml\" TargetMode=\"External\"",
                ),
            )],
        );
        assert!(require_modern_comment_format(&external.package().unwrap()).is_err());
    }

    #[test]
    fn native_replies_roundtrip_parent_and_durable_graph_with_word_story_marks() {
        for filename in ["report.docx", "report.docm"] {
            let source = modern_corpus(filename);
            let before = source.package().unwrap();
            let plan =
                plan_reply(&before, "0", 10000, &REPLY_ACTOR, "Agreed.\nNext\tstep.").unwrap();
            assert_eq!(plan.parent_id, "0");
            assert_eq!(plan.comment_id, "10000");
            let edited = with_thread_patches(&source, plan.patches);
            let after = edited.package().unwrap();
            verify_reply(&after, "10000", "0", "Agreed.\nNext\tstep.").unwrap();
            let graph = read_threads(&after).unwrap();
            assert_eq!(graph["10000"].parent_id.as_deref(), Some("0"));
            assert!(graph["10000"].paragraph_id.is_some());
            assert_eq!(graph["10000"].date_utc.as_deref(), REPLY_ACTOR.date);
            assert_ne!(graph["0"].durable_id, graph["10000"].durable_id);
            let parent_anchor = comment_anchor(&after, "0").unwrap();
            let reply_anchor = comment_anchor(&after, "10000").unwrap();
            assert_eq!(parent_anchor.part, reply_anchor.part);
            assert!(reply_anchor.start.unwrap().start > parent_anchor.start.unwrap().start);
            assert!(reply_anchor.end.unwrap().start > parent_anchor.end.unwrap().start);
            assert!(reply_anchor.end.unwrap().end < parent_anchor.reference.start);
            assert_eq!(
                source.descriptor().paragraphs[0].text,
                edited.descriptor().paragraphs[0].text
            );
            let root_date = super::super::parse_comments(before.part(COMMENTS_PART).unwrap())
                .unwrap()
                .into_iter()
                .find(|comment| comment.id == "0")
                .unwrap()
                .date;
            assert_eq!(graph["0"].date_utc, root_date);
            let missing_markers = patched(
                &edited,
                &[(
                    "word/document.xml",
                    before.xml("word/document.xml").unwrap().into(),
                )],
            );
            assert!(verify_reply(
                &missing_markers.package().unwrap(),
                "10000",
                "0",
                "Agreed.\nNext\tstep."
            )
            .unwrap_err()
            .contains("no story reference"));
            assert_eq!(
                before.part("word/vbaProject.bin"),
                after.part("word/vbaProject.bin")
            );
            assert!(super::plan(&after, "0")
                .unwrap_err()
                .contains("has replies 10000"));
            let again =
                plan_reply(&before, "0", 10000, &REPLY_ACTOR, "Agreed.\nNext\tstep.").unwrap();
            let replay = with_thread_patches(&source, again.patches);
            assert_eq!(edited.source_bytes(), replay.source_bytes());
        }
    }

    #[test]
    fn native_thread_resolve_reopen_and_leaf_deletion_preserve_siblings() {
        let source = modern_corpus("report.docx");
        let package = source.package().unwrap();
        let source = with_thread_patches(
            &source,
            plan_reply(&package, "0", 10000, &REPLY_ACTOR, "First reply")
                .unwrap()
                .patches,
        );
        let package = source.package().unwrap();
        let source = with_thread_patches(
            &source,
            plan_reply(&package, "10000", 10001, &REPLY_ACTOR, "Nested reply")
                .unwrap()
                .patches,
        );
        let package = source.package().unwrap();
        let source = with_thread_patches(&source, plan_set_resolved(&package, "0", true).unwrap());
        let package = source.package().unwrap();
        assert!(read_threads(&package).unwrap()["0"].done);
        assert!(read_threads(&package).unwrap()["10000"].done);
        assert!(read_threads(&package).unwrap()["10001"].done);
        verify_resolved(&package, "0", true).unwrap();
        assert!(plan_reply(&package, "10000", 10002, &REPLY_ACTOR, "Wait")
            .unwrap_err()
            .contains("reopen conversation 0"));
        assert!(plan_set_resolved(&package, "10000", true)
            .unwrap_err()
            .contains("root conversation"));
        assert!(super::plan(&package, "10000")
            .unwrap_err()
            .contains("10001"));
        let source = with_thread_patches(&source, plan_set_resolved(&package, "0", false).unwrap());
        let package = source.package().unwrap();
        assert!(!read_threads(&package).unwrap()["0"].done);
        assert!(!read_threads(&package).unwrap()["10000"].done);
        assert!(!read_threads(&package).unwrap()["10001"].done);
        verify_resolved(&package, "0", false).unwrap();
        let original_parent = read_threads(&package).unwrap()["0"].clone();
        let source = with_thread_patches(&source, super::plan(&package, "10001").unwrap().patches);
        let package = source.package().unwrap();
        verify_deleted(&package, "10001").unwrap();
        assert_eq!(read_threads(&package).unwrap()["0"], original_parent);
        verify_reply(&package, "10000", "0", "First reply").unwrap();
        let source = with_thread_patches(&source, super::plan(&package, "10000").unwrap().patches);
        let package = source.package().unwrap();
        let source = with_thread_patches(&source, super::plan(&package, "0").unwrap().patches);
        let package = source.package().unwrap();
        assert!(read_threads(&package).unwrap().is_empty());
        for kind in ThreadPartKind::ALL {
            assert!(package.has_part(kind.path()));
        }
    }

    #[test]
    fn native_word_saved_thread_retains_anchors_dates_and_supports_nested_reply() {
        let source = corpus("native-word/comment-thread-roundtrip.docx");
        let package = source.package().unwrap();
        let graph = read_threads(&package).unwrap();
        assert_eq!(graph.len(), 2);
        assert_eq!(graph["1"].parent_id.as_deref(), Some("0"));
        for id in ["0", "1"] {
            assert_eq!(graph[id].date_utc.as_deref(), Some("2026-09-18T12:00:00Z"));
            assert!(graph[id].durable_id.is_some());
            assert!(comment_anchor(&package, id).unwrap().start.is_some());
        }
        verify_reply(&package, "1", "0", "Confirmed: the next fiscal year.").unwrap();
        assert_eq!(
            source.descriptor().comments[0].author.as_deref(),
            Some("Analyst")
        );
        assert_eq!(
            source.descriptor().comments[1].author.as_deref(),
            Some("Reviewer")
        );
        let replied = with_thread_patches(
            &source,
            plan_reply(
                &package,
                "1",
                10000,
                &REPLY_ACTOR,
                "Native parent retained.",
            )
            .unwrap()
            .patches,
        );
        let package = replied.package().unwrap();
        verify_reply(&package, "10000", "1", "Native parent retained.").unwrap();
        let deleted = with_thread_patches(&replied, plan(&package, "10000").unwrap().patches);
        let package = deleted.package().unwrap();
        assert_eq!(read_threads(&package).unwrap(), graph);
        verify_reply(&package, "1", "0", "Confirmed: the next fiscal year.").unwrap();
    }

    #[test]
    fn native_word_resolved_thread_requires_all_members_done_and_reopens_consistently() {
        for filename in [
            "native-word/comment-thread-resolved-roundtrip.docx",
            "native-word/comment-thread-resolved-format-roundtrip.docx",
        ] {
            let source = corpus(filename);
            let package = source.package().unwrap();
            verify_resolved(&package, "0", true).unwrap();
            let graph = read_threads(&package).unwrap();
            assert!(graph["0"].done && graph["1"].done);
            let cex = package.xml(ThreadPartKind::Extended.path()).unwrap();
            let nodes = xml_nodes(cex).unwrap();
            let reply = nodes
                .iter()
                .find(|node| {
                    node.attr(ThreadPartKind::Extended.namespace(), "paraId")
                        == graph["1"].paragraph_id.as_deref()
                })
                .unwrap();
            let broken = patched(
                &source,
                &[(
                    ThreadPartKind::Extended.path(),
                    set_xml_attribute(
                        cex,
                        reply,
                        ThreadPartKind::Extended.namespace(),
                        "done",
                        "0",
                    )
                    .unwrap(),
                )],
            );
            assert!(read_threads(&broken.package().unwrap()).unwrap()["0"].done);
            assert!(verify_resolved(&broken.package().unwrap(), "0", true).is_err());
            let reopened =
                with_thread_patches(&source, plan_set_resolved(&package, "0", false).unwrap());
            let package = reopened.package().unwrap();
            verify_resolved(&package, "0", false).unwrap();
            verify_reply(&package, "1", "0", "Confirmed: the next fiscal year.").unwrap();
            let resolved =
                with_thread_patches(&reopened, plan_set_resolved(&package, "0", true).unwrap());
            assert_eq!(read_threads(&resolved.package().unwrap()).unwrap(), graph);
        }
    }

    #[test]
    fn resolving_a_conversation_keeps_an_independent_conversation_state() {
        let source = corpus("native-word/comment-thread-roundtrip.docx");
        let (source, _) = source
            .apply(&transaction(
                &source,
                vec![DocxOperation::AddComment {
                    anchor: source.descriptor().paragraphs[0].anchor.clone(),
                    text: "Independent conversation".into(),
                }],
            ))
            .unwrap();
        let independent = source
            .descriptor()
            .comments
            .iter()
            .find(|comment| comment.text == "Independent conversation")
            .unwrap()
            .id
            .clone();
        let package = source.package().unwrap();
        let resolved =
            with_thread_patches(&source, plan_set_resolved(&package, "0", true).unwrap());
        let package = resolved.package().unwrap();
        verify_resolved(&package, "0", true).unwrap();
        verify_resolved(&package, &independent, false).unwrap();
        let both = with_thread_patches(
            &resolved,
            plan_set_resolved(&package, &independent, true).unwrap(),
        );
        let package = both.package().unwrap();
        let reopened = with_thread_patches(&both, plan_set_resolved(&package, "0", false).unwrap());
        let package = reopened.package().unwrap();
        verify_resolved(&package, "0", false).unwrap();
        verify_resolved(&package, &independent, true).unwrap();
    }

    #[test]
    fn reply_keeps_shared_run_text_outside_the_range_and_supports_point_anchors() {
        let original = modern_corpus("report.docx");
        let package = original.package().unwrap();
        let anchor = comment_anchor(&package, "0").unwrap();
        let mut main = package.xml(&anchor.part).unwrap().to_string();
        main.insert_str(anchor.reference.end, "<w:t>Outside the comment.</w:t>");
        let source = patched(&original, &[(&anchor.part, main)]);
        let before = source.package().unwrap();
        let result = with_thread_patches(
            &source,
            plan_reply(&before, "0", 10000, &REPLY_ACTOR, "Reply")
                .unwrap()
                .patches,
        );
        let after = result.package().unwrap();
        let reply = comment_anchor(&after, "10000").unwrap();
        let main = after.xml(&reply.part).unwrap();
        assert!(reply.end.unwrap().end < main.find("Outside the comment.").unwrap());
        verify_reply(&after, "10000", "0", "Reply").unwrap();
        let root = comment_anchor(&before, "0").unwrap();
        let point = patched(
            &source,
            &[(
                &root.part,
                remove_spans(
                    before.xml(&root.part).unwrap(),
                    vec![root.start.unwrap(), root.end.unwrap()],
                ),
            )],
        );
        let package = point.package().unwrap();
        let point = with_thread_patches(
            &point,
            plan_reply(&package, "0", 10000, &REPLY_ACTOR, "Point reply")
                .unwrap()
                .patches,
        );
        let package = point.package().unwrap();
        assert!(comment_anchor(&package, "10000").unwrap().start.is_none());
        verify_reply(&package, "10000", "0", "Point reply").unwrap();
    }

    #[test]
    fn reply_refuses_orphan_incomplete_and_cross_story_parent_anchors() {
        let source = modern_corpus("report.docx");
        let package = source.package().unwrap();
        let anchor = comment_anchor(&package, "0").unwrap();
        let main = package.xml(&anchor.part).unwrap();
        for spans in [vec![anchor.start.unwrap()], vec![anchor.reference]] {
            let broken = patched(&source, &[(&anchor.part, remove_spans(main, spans))]);
            assert!(plan_reply(
                &broken.package().unwrap(),
                "0",
                10000,
                &REPLY_ACTOR,
                "Reply"
            )
            .is_err());
        }
        let duplicate = patched(
            &source,
            &[(
                "word/header-ambiguous.xml",
                format!(
                    r#"<w:hdr xmlns:w="{}"><w:p><w:r><w:commentReference w:id="0"/></w:r></w:p></w:hdr>"#,
                    anchor.namespace
                ),
            )],
        );
        assert!(plan_reply(
            &duplicate.package().unwrap(),
            "0",
            10000,
            &REPLY_ACTOR,
            "Reply"
        )
        .unwrap_err()
        .contains("ambiguous"));
    }

    #[test]
    fn native_thread_metadata_uses_last_paragraph_and_preserves_reactions() {
        let source = modern_corpus("report.docx");
        let package = source.package().unwrap();
        let source = with_thread_patches(
            &source,
            plan_reply(&package, "0", 10000, &REPLY_ACTOR, "Reply")
                .unwrap()
                .patches,
        );
        let package = source.package().unwrap();
        let original_graph = read_threads(&package).unwrap();
        let earlier = format!(
            r#"<w:p xmlns:w14="{W14}" w14:paraId="00000044"><w:r><w:t>Earlier paragraph.</w:t></w:r></w:p>"#
        );
        let xml = package.xml(COMMENTS_PART).unwrap();
        let comments = xml.replacen("<w:p", &format!("{earlier}<w:p"), 1);
        let cex_path = ThreadPartKind::Extensible.path();
        let cex = package.xml(cex_path).unwrap();
        let nodes = xml_nodes(cex).unwrap();
        let parent = nodes
            .iter()
            .find(|node| {
                node.parent == Some(0)
                    && node.attr(ThreadPartKind::Extensible.namespace(), "durableId")
                        == original_graph["0"].durable_id.as_deref()
            })
            .unwrap();
        let mut reactions = cex.to_string();
        let retained = r#"<g:extLst><future:reaction xmlns:future="urn:future-reactions" user="A&amp;B"/></g:extLst>"#;
        reactions.replace_range(
            parent.open_end - 2..parent.open_end,
            &format!(">{retained}</{}>", parent.qualified),
        );
        let source = patched(
            &source,
            &[(COMMENTS_PART, comments), (cex_path, reactions.clone())],
        );
        let package = source.package().unwrap();
        assert_eq!(
            read_threads(&package).unwrap()["0"].paragraph_id,
            original_graph["0"].paragraph_id
        );
        let source = with_thread_patches(
            &source,
            plan_reply(&package, "0", 10002, &REPLY_ACTOR, "Another reply")
                .unwrap()
                .patches,
        );
        let package = source.package().unwrap();
        assert!(package.xml(cex_path).unwrap().contains(retained));
        let source = with_thread_patches(&source, super::plan(&package, "10000").unwrap().patches);
        assert!(source
            .package()
            .unwrap()
            .xml(cex_path)
            .unwrap()
            .contains(retained));
    }

    #[test]
    fn native_thread_read_refuses_cycles_missing_parents_and_duplicate_durable_ids() {
        let source = modern_corpus("report.docx");
        let package = source.package().unwrap();
        let source = with_thread_patches(
            &source,
            plan_reply(&package, "0", 10000, &REPLY_ACTOR, "Reply")
                .unwrap()
                .patches,
        );
        let package = source.package().unwrap();
        let graph = read_threads(&package).unwrap();
        let ex_path = ThreadPartKind::Extended.path();
        let original = package.xml(ex_path).unwrap();
        let parent = graph["0"].paragraph_id.as_deref().unwrap();
        let reply = graph["10000"].paragraph_id.as_deref().unwrap();
        for (replacement, reason) in [
            (format!(r#"paraIdParent="{reply}""#), "cycle"),
            (r#"paraIdParent="7FFFFFFE""#.into(), "missing"),
        ] {
            let broken = patched(
                &source,
                &[(
                    ex_path,
                    original.replace(&format!(r#"paraIdParent="{parent}""#), &replacement),
                )],
            );
            assert!(read_threads(&broken.package().unwrap())
                .unwrap_err()
                .contains(reason));
            assert!(super::plan(&broken.package().unwrap(), "10000").is_err());
        }
        // A lookalike foreign parent attribute must not flatten the reply.
        let foreign = patched(
            &source,
            &[(
                ex_path,
                original.replace("g:paraIdParent=", "xmlns:x=\"urn:other\" x:paraIdParent="),
            )],
        );
        assert!(read_threads(&foreign.package().unwrap())
            .unwrap_err()
            .contains("unsupported comment metadata"));
        assert!(foreign.descriptor().comment_thread_warning.is_some());
        let ids_path = ThreadPartKind::Ids.path();
        let broken = patched(
            &source,
            &[(
                ids_path,
                package.xml(ids_path).unwrap().replace(
                    graph["10000"].durable_id.as_deref().unwrap(),
                    graph["0"].durable_id.as_deref().unwrap(),
                ),
            )],
        );
        assert!(read_threads(&broken.package().unwrap())
            .unwrap_err()
            .contains("duplicate"));
    }

    #[test]
    fn native_comment_paragraphs_retain_attributed_revision_text() {
        let source = corpus("review.docx");
        let paragraphs = read_comment_paragraphs(&source.package().unwrap()).unwrap();
        let comment = &paragraphs["0"];
        assert!(!comment.is_empty());
        assert!(comment
            .iter()
            .flat_map(|paragraph| &paragraph.runs)
            .any(|run| run
                .change
                .as_ref()
                .is_some_and(|change| change.author.is_some())
                && !run.text.is_empty()));
        assert!(comment
            .iter()
            .all(|paragraph| paragraph.anchor.part == COMMENTS_PART));
    }
}
