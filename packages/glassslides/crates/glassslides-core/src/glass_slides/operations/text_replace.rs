//! Run-preserving find-and-replace of one match in DrawingML paragraphs.
//!
//! Matching reads each paragraph as a reader shows it: its runs' and fields'
//! text in order, with line breaks contributing nothing, and paragraphs
//! joined by line feeds, so `find` and `replace` cannot hold a line feed.
//! Matches are non-overlapping, counted from the start. The replacement goes
//! into the first run the match touches, keeping that run's properties and
//! link; the rest of the match leaves the runs after it, which stay in place
//! even when emptied. A match that touches a field, crosses a line break, or
//! spans a hyperlink run and another run refuses, so fields and links
//! survive. This mirrors the host's `RunReplacementEngine` for one match;
//! `pptx_edit`'s exact replacements could compile to it.
use super::patch::attributes;
use super::structure::refused;
use super::text::validate_text;
use crate::glass_slides::{xml, SlidesError};
use std::ops::Range;

/// One `find` → `replace` of match `occurrence` (1-based). Without an
/// occurrence, `find` must match exactly once.
pub(super) struct TextReplacement<'a> {
    pub find: &'a str,
    pub replace: &'a str,
    pub occurrence: Option<u32>,
}

/// The splices that replace the chosen match, which match it was, and how
/// many there are.
pub(super) struct FoundMatch {
    pub edits: Vec<(Range<usize>, String)>,
    pub occurrence: usize,
    pub count: usize,
}

/// A run or field's text in a paragraph, or a line break.
enum Piece<'a> {
    Text {
        /// The `t` element; `None` for a run without one.
        node: Option<&'a xml::Element>,
        field: bool,
        link: bool,
    },
    Break,
}

impl Piece<'_> {
    fn text(&self) -> &str {
        match self {
            Self::Text {
                node: Some(node), ..
            } => &node.text,
            _ => "",
        }
    }
}

impl TextReplacement<'_> {
    pub fn validate(&self) -> Result<(), SlidesError> {
        if self.find.is_empty() {
            return Err(refused("Replacement needs text to find"));
        }
        validate_text(self.find)?;
        validate_text(self.replace)?;
        if self.find.contains('\n') || self.replace.contains('\n') {
            return Err(refused(
                "Find and replacement text must each lie within one paragraph; set_notes rewrites whole notes",
            ));
        }
        if self.occurrence == Some(0) {
            return Err(refused("Occurrence is 1-based"));
        }
        Ok(())
    }

    /// The 1-based match to replace among `count`, or why none can be.
    fn chosen(&self, count: usize) -> Result<usize, SlidesError> {
        let find = self.find;
        match (self.occurrence, count) {
            (_, 0) => Err(refused(format!("\"{find}\" is not in the text"))),
            (None, 1) => Ok(1),
            (None, _) => Err(refused(format!(
                "\"{find}\" occurs {count} times; name the occurrence (1–{count}) to replace"
            ))),
            (Some(wanted), _) if wanted as usize > count => Err(refused(format!(
                "\"{find}\" occurs only {count} times, so there is no occurrence {wanted}"
            ))),
            (Some(wanted), _) => Ok(wanted as usize),
        }
    }

    /// `text` (paragraphs joined by line feeds, as the descriptor reads
    /// notes) with the chosen match replaced; `None` when it cannot be.
    pub fn expected(&self, text: &str) -> Option<String> {
        let matches: Vec<usize> = text.match_indices(self.find).map(|(at, _)| at).collect();
        let at = matches[self.chosen(matches.len()).ok()? - 1];
        Some(format!(
            "{}{}{}",
            &text[..at],
            self.replace,
            &text[at + self.find.len()..]
        ))
    }

    /// The splices, into the XML the `paragraphs` were parsed from, that
    /// replace the chosen match.
    pub fn apply(&self, paragraphs: Vec<&xml::Element>) -> Result<FoundMatch, SlidesError> {
        let paragraphs = paragraphs
            .into_iter()
            .map(pieces)
            .collect::<Result<Vec<_>, _>>()?;
        let matches: Vec<(usize, usize)> = paragraphs
            .iter()
            .enumerate()
            .flat_map(|(index, pieces)| {
                let text: String = pieces.iter().map(Piece::text).collect();
                text.match_indices(self.find)
                    .map(|(at, _)| (index, at))
                    .collect::<Vec<_>>()
            })
            .collect();
        let occurrence = self.chosen(matches.len())?;
        let (index, start) = matches[occurrence - 1];
        let end = start + self.find.len();
        let mut touched = Vec::new();
        let mut offset = 0;
        for piece in &paragraphs[index] {
            let from = offset;
            offset += piece.text().len();
            match piece {
                Piece::Break if start < from && from < end => {
                    return Err(refused(format!("\"{}\" crosses a line break; replace the text on each side of it separately", self.find)));
                }
                Piece::Text {
                    node: Some(node),
                    field,
                    link,
                } if from < end && start < offset => touched.push((node, from, *field, *link)),
                _ => {}
            }
        }
        if touched.iter().any(|(_, _, field, _)| *field) {
            return Err(refused(format!(
                "\"{}\" touches a field (such as a slide number or date), which PowerPoint recomputes; fields are kept",
                self.find
            )));
        }
        if touched.len() > 1 && touched.iter().any(|(_, _, _, link)| *link) {
            return Err(refused(format!(
                "\"{}\" spans a hyperlink and other text; replace text inside the link or outside it so the link is kept",
                self.find
            )));
        }
        let last = touched.len() - 1;
        let edits = touched
            .iter()
            .enumerate()
            .map(|(position, (node, from, _, _))| {
                let text = node.text.as_str();
                let head = if position == 0 {
                    format!("{}{}", &text[..start - from], self.replace)
                } else {
                    String::new()
                };
                let tail = if position == last {
                    &text[end - from..]
                } else {
                    ""
                };
                (
                    node.span.clone(),
                    format!(
                        "<{0}{1}>{2}</{0}>",
                        node.qualified,
                        attributes(&node.attrs),
                        xml::escape(&format!("{head}{tail}"))
                    ),
                )
            })
            .collect();
        Ok(FoundMatch {
            edits,
            occurrence,
            count: matches.len(),
        })
    }
}

/// A paragraph's runs, fields and line breaks in order. Text anywhere else
/// in it (a run holding two `t`, or text inside an extension) refuses: a
/// splice could not keep it where a reader shows it.
fn pieces(paragraph: &xml::Element) -> Result<Vec<Piece<'_>>, SlidesError> {
    let pieces: Vec<Piece> = paragraph
        .children
        .iter()
        .filter_map(|node| match node.name.as_str() {
            "r" | "fld" => Some(Piece::Text {
                node: node.child("t"),
                field: node.name == "fld",
                link: node.child("rPr").is_some_and(|properties| {
                    properties.child("hlinkClick").is_some()
                        || properties.child("hlinkMouseOver").is_some()
                }),
            }),
            "br" => Some(Piece::Break),
            _ => None,
        })
        .collect();
    let mapped = pieces
        .iter()
        .filter(|piece| matches!(piece, Piece::Text { node: Some(_), .. }))
        .count();
    if paragraph.descendants("t").count() != mapped {
        return Err(refused(
            "A paragraph holds text outside its runs and fields, so GlassSlides cannot replace text in it",
        ));
    }
    Ok(pieces)
}
