//! Bounded XML inventory with original byte spans. Surgery never serializes
//! untouched XML. Namespace prefixes remain owned by the source package.
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;

use quick_xml::events::{attributes::Attribute, Event};
use quick_xml::{Decoder, Reader};

use super::limits::{MAX_XML_DEPTH, MAX_XML_ELEMENTS};
use super::{SlidesError, SlidesErrorKind};

#[derive(Debug, Clone)]
pub(super) struct Element {
    pub name: String,
    pub qualified: String,
    pub attrs: BTreeMap<String, String>,
    pub span: Range<usize>,
    pub children: Vec<Element>,
    pub text: String,
}

impl Element {
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str)
    }

    pub fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|node| node.name == name)
    }

    pub fn descendants<'a>(&'a self, name: &str) -> std::vec::IntoIter<&'a Self> {
        let mut nodes = Vec::new();
        self.collect(name, &mut nodes);
        nodes.into_iter()
    }

    fn collect<'a>(&'a self, name: &str, out: &mut Vec<&'a Self>) {
        if self.name == name {
            out.push(self);
        }
        for child in &self.children {
            child.collect(name, out);
        }
    }

    pub fn first(&self, name: &str) -> Option<&Self> {
        self.descendants(name).next()
    }
}

pub(super) fn parse(source: &str) -> Result<Element, SlidesError> {
    let mut reader = Reader::from_str(source);
    let mut stack: Vec<Element> = Vec::new();
    let mut root = None;
    let mut count = 0usize;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|error| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                format!("Invalid slide XML: {error}"),
            )
        })?;
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                count += 1;
                if count > MAX_XML_ELEMENTS {
                    return Err(SlidesError::new(
                        SlidesErrorKind::LimitExceeded,
                        format!("Slide XML exceeds {MAX_XML_ELEMENTS} elements in one part"),
                    ));
                }
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(SlidesError::new(
                        SlidesErrorKind::LimitExceeded,
                        format!("Slide XML nests deeper than {MAX_XML_DEPTH} levels"),
                    ));
                }
                let mut attrs = BTreeMap::new();
                for attribute in tag.attributes() {
                    let attribute = attribute.map_err(|error| {
                        SlidesError::new(SlidesErrorKind::Malformed, error.to_string())
                    })?;
                    attrs.insert(
                        String::from_utf8_lossy(attribute.key.as_ref()).into_owned(),
                        unescaped_value(&attribute, reader.decoder()).map_err(|error| {
                            SlidesError::new(SlidesErrorKind::Malformed, error.to_string())
                        })?,
                    );
                }
                let element = Element {
                    name: String::from_utf8_lossy(tag.local_name().as_ref()).into_owned(),
                    qualified: String::from_utf8_lossy(tag.name().as_ref()).into_owned(),
                    attrs,
                    span: start..reader.buffer_position() as usize,
                    children: Vec::new(),
                    text: String::new(),
                };
                if matches!(event, Event::Start(_)) {
                    stack.push(element);
                } else {
                    append(element, &mut stack, &mut root)?;
                }
            }
            Event::End(_) => {
                let mut element = stack.pop().ok_or_else(|| {
                    SlidesError::new(SlidesErrorKind::Malformed, "Unbalanced slide XML")
                })?;
                element.span.end = reader.buffer_position() as usize;
                append(element, &mut stack, &mut root)?;
            }
            Event::Text(_) | Event::GeneralRef(_) => {
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(&event_text(&event).map_err(|error| {
                        SlidesError::new(SlidesErrorKind::Malformed, error.to_string())
                    })?);
                }
            }
            Event::CData(text) => {
                if let Some(element) = stack.last_mut() {
                    element
                        .text
                        .push_str(std::str::from_utf8(&text).map_err(|error| {
                            SlidesError::new(SlidesErrorKind::Malformed, error.to_string())
                        })?);
                }
            }
            Event::DocType(_) => {
                return Err(SlidesError::new(
                    SlidesErrorKind::Malformed,
                    "DTD declarations are not supported in slides",
                ))
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(SlidesError::new(
            SlidesErrorKind::Malformed,
            "Truncated slide XML",
        ));
    }
    root.ok_or_else(|| {
        SlidesError::new(SlidesErrorKind::Malformed, "Slide XML has no root element")
    })
}

/// The characters a text event adds to its element: a text node's own, or
/// the one a reference such as `&amp;` or `&#x20;` stands for. quick-xml
/// reports each reference as its own `Event::GeneralRef` between the text
/// around it; any other event adds nothing.
fn event_text<'a>(event: &Event<'a>) -> Result<Cow<'a, str>, quick_xml::Error> {
    Ok(match event {
        Event::Text(text) => text.decode()?,
        Event::GeneralRef(reference) => {
            let reference = format!("&{};", reference.decode()?);
            quick_xml::escape::unescape(&reference)?.into_owned().into()
        }
        _ => "".into(),
    })
}

/// An attribute's value decoded and unescaped, nothing more: quick-xml's
/// `decoded_and_normalized_value` also turns raw tabs and line breaks into
/// spaces (XML 1.0 §3.3.3), which would change the values
/// surgery reads back and rewrites.
fn unescaped_value(
    attribute: &Attribute<'_>,
    decoder: Decoder,
) -> Result<String, quick_xml::Error> {
    let decoded = decoder.decode(attribute.value.as_ref())?;
    Ok(quick_xml::escape::unescape(&decoded)?.into_owned())
}

fn append(
    element: Element,
    stack: &mut [Element],
    root: &mut Option<Element>,
) -> Result<(), SlidesError> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(element);
    } else if root.replace(element).is_some() {
        return Err(SlidesError::new(
            SlidesErrorKind::Malformed,
            "Slide XML has multiple roots",
        ));
    }
    Ok(())
}

pub(super) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(super) fn relationship_part(part: &str) -> String {
    let (directory, filename) = part.rsplit_once('/').unwrap_or(("", part));
    format!("{directory}/_rels/{filename}.rels")
}

pub(super) fn resolve_part(base: &str, target: &str) -> Result<String, SlidesError> {
    if target.contains('\\') || target.contains(':') || target.contains('#') || target.contains('?')
    {
        return Err(SlidesError::new(
            SlidesErrorKind::Malformed,
            format!("Unsupported package relationship target: {target}"),
        ));
    }
    let mut parts: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        base.rsplit_once('/')
            .map(|(parent, _)| parent.split('/').collect())
            .unwrap_or_default()
    };
    for component in target.trim_start_matches('/').split('/') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or_else(|| {
                    SlidesError::new(
                        SlidesErrorKind::Malformed,
                        "Package relationship escapes its root",
                    )
                })?;
            }
            value => parts.push(value),
        }
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn references_read_as_the_characters_they_stand_for() {
        // quick-xml reports `&amp;` or `&#x20;` as an event of its own
        // between the text around it; `parse` joins it back.
        let root = super::parse(
            "<a:t xmlns:a=\"a\" title=\"R&amp;D\" note=\"one\ntwo\">Q3 &amp; Q4 &lt;draft&gt;&#x20;</a:t>",
        )
        .unwrap();
        assert_eq!(root.text, "Q3 & Q4 <draft> ");
        assert_eq!(root.attr("title"), Some("R&D"));
        // Unescaped only: a raw line feed in a value stays one.
        assert_eq!(root.attr("note"), Some("one\ntwo"));
    }
}
