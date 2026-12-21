//! Resolve paragraph numbering, and the language a list label is spelled in,
//! inherited through paragraph styles. This is semantic inspection; list
//! labels are resolved separately from page layout.

use std::collections::{HashMap, HashSet};

use quick_xml::{events::Event, Reader};

use super::{attribute, DocxParagraph};

#[derive(Default, Clone)]
struct ParagraphStyle {
    based_on: Option<String>,
    numbering_id: Option<String>,
    numbering_level: Option<usize>,
    /// `w:rPr/w:lang/@w:val`: the language of the style's paragraph marks.
    language: Option<String>,
}

#[derive(Default)]
pub(super) struct ParagraphStyles {
    styles: HashMap<String, ParagraphStyle>,
    default_style: Option<String>,
    /// `w:docDefaults/w:rPrDefault/w:rPr/w:lang/@w:val`.
    default_language: Option<String>,
}

impl ParagraphStyles {
    pub(super) fn parse(xml: &str) -> Result<Self, String> {
        let mut reader = Reader::from_str(xml);
        let mut result = Self::default();
        let mut path = Vec::new();
        let mut current = None;
        loop {
            let event = reader
                .read_event()
                .map_err(|error| format!("Invalid styles.xml: {error}"))?;
            let empty = matches!(&event, Event::Empty(_));
            match event {
                Event::Start(element) | Event::Empty(element) => {
                    let name = super::wml::local_name(element.name().as_ref());
                    if name == "lang" && path == ["styles", "docDefaults", "rPrDefault", "rPr"] {
                        result.default_language = attribute(&element, b"val")?;
                    } else if name == "style" && path.last().map(String::as_str) == Some("styles") {
                        current = None;
                        if attribute(&element, b"type")?.as_deref() == Some("paragraph") {
                            if let Some(id) = attribute(&element, b"styleId")? {
                                if matches!(
                                    attribute(&element, b"default")?.as_deref(),
                                    Some("1" | "true" | "on")
                                ) {
                                    result.default_style = Some(id.clone());
                                }
                                result.styles.insert(id.clone(), ParagraphStyle::default());
                                current = Some(id);
                            }
                        }
                    } else if let Some(style) =
                        current.as_ref().and_then(|id| result.styles.get_mut(id))
                    {
                        if name == "basedOn" && path.len() == 2 && path[1] == "style" {
                            style.based_on = attribute(&element, b"val")?;
                        } else if name == "numId" && path == ["styles", "style", "pPr", "numPr"] {
                            style.numbering_id = attribute(&element, b"val")?;
                        } else if name == "ilvl" && path == ["styles", "style", "pPr", "numPr"] {
                            style.numbering_level =
                                attribute(&element, b"val")?.and_then(|value| value.parse().ok());
                        } else if name == "lang" && path == ["styles", "style", "rPr"] {
                            style.language = attribute(&element, b"val")?;
                        }
                    }
                    if !empty {
                        path.push(name);
                    } else if name == "style" {
                        current = None;
                    }
                }
                Event::End(element) => {
                    if element.local_name().as_ref() == b"style" {
                        current = None;
                    }
                    path.pop();
                }
                Event::Eof if !path.is_empty() => {
                    return Err("Invalid styles.xml: unclosed elements".into())
                }
                Event::Eof => break,
                _ => {}
            }
        }
        Ok(result)
    }

    fn numbering(
        &self,
        style_id: Option<&str>,
        resolved: &mut HashMap<String, ParagraphStyle>,
    ) -> ParagraphStyle {
        let mut next = style_id.or(self.default_style.as_deref());
        let mut seen = HashSet::new();
        let mut chain = Vec::new();
        let mut result = ParagraphStyle::default();
        while let Some(id) = next {
            if let Some(value) = resolved.get(id) {
                result = value.clone();
                break;
            }
            if !seen.insert(id) {
                break;
            }
            let Some(style) = self.styles.get(id) else {
                break;
            };
            chain.push((id, style));
            next = style.based_on.as_deref();
        }
        for (id, style) in chain.into_iter().rev() {
            result.numbering_id = style.numbering_id.clone().or(result.numbering_id);
            result.numbering_level = style.numbering_level.or(result.numbering_level);
            resolved.insert(id.to_string(), result.clone());
        }
        result
    }

    /// The language a paragraph of `style_id` (or the default paragraph
    /// style) takes from its style chain, else from the document defaults.
    pub(super) fn language(&self, style_id: Option<&str>) -> Option<&str> {
        let mut next = style_id.or(self.default_style.as_deref());
        let mut seen = HashSet::new();
        while let Some(id) = next.filter(|id| seen.insert(*id)) {
            let Some(style) = self.styles.get(id) else {
                break;
            };
            if let Some(language) = &style.language {
                return Some(language);
            }
            next = style.based_on.as_deref();
        }
        self.default_language.as_deref()
    }

    pub(super) fn apply(&self, paragraphs: &mut [DocxParagraph]) {
        let mut resolved = HashMap::new();
        for paragraph in paragraphs {
            let inherited = self.numbering(paragraph.style_id.as_deref(), &mut resolved);
            paragraph.numbering_id = paragraph
                .numbering_id
                .take()
                .or(inherited.numbering_id)
                .filter(|id| id != "0");
            paragraph.numbering_level = paragraph.numbering_level.or(inherited.numbering_level);
            if paragraph.numbering_id.is_some() {
                paragraph.numbering_level = Some(paragraph.numbering_level.unwrap_or(0));
            } else {
                paragraph.numbering_level = None;
            }
        }
    }
}
