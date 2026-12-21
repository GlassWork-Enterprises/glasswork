//! Text boxes Word saves twice.
//!
//! Word 2010+ writes a text box as `mc:AlternateContent`: a DrawingML
//! shape in `mc:Choice` and the same story again in a VML shape in
//! `mc:Fallback`, for readers that predate DrawingML. Both hold a
//! `w:txbxContent`, so every paragraph of the box appears twice.
//!
//! The reader keeps both copies — each is a real `w:p`, and the four
//! paragraph walks count every one, so ordinals stay what they were — and
//! labels them. Reads take one branch: the first `mc:Choice`, the copy Word
//! and LibreOffice show. Edits land on that copy and are applied
//! identically to its legacy twin, or refused; an edit aimed at the legacy
//! copy is refused. An edit reaches both copies or neither, so it never
//! leaves them apart.

use serde::{Deserialize, Serialize};

use super::{
    DocxAnchor, DocxChangeIdentity, DocxDescriptor, DocxOperation, DocxParagraph, DocxRun,
};

pub(super) const MC_NAMESPACE: &[u8] =
    b"http://schemas.openxmlformats.org/markup-compatibility/2006";

/// Which copy of a twice-saved text box a paragraph belongs to.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxAlternateBranch {
    /// The first `mc:Choice`: the copy Word 2010+ shows, and the one
    /// search reads and edits address.
    Choice,
    /// `mc:Fallback` (or a later `mc:Choice`): the legacy copy older
    /// readers show. Search skips it and edits to it are refused.
    Fallback,
}

/// Set on a text-box paragraph when its `mc:AlternateContent` holds text-box
/// paragraphs in both branches. A box saved once has none.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxAlternate {
    pub branch: DocxAlternateBranch,
    /// The same paragraph in the other branch, paired by position. `None`
    /// when the copies cannot be matched one to one — the branches hold
    /// different numbers of paragraphs, or the box sits inside another
    /// twice-saved box and so has more than one other copy — and edits to
    /// either are refused.
    pub twin_ordinal: Option<usize>,
}

impl DocxParagraph {
    /// The legacy copy of a twice-saved text box: the paragraph a reading
    /// skips because its twin already carries the same text.
    pub fn is_alternate_fallback(&self) -> bool {
        self.alternate
            .as_ref()
            .is_some_and(|alternate| alternate.branch == DocxAlternateBranch::Fallback)
    }
}

/// One open `mc:AlternateContent` during the reader's walk: which branch
/// the walk is in, and the paragraphs (reader ordinals) each branch closed,
/// including those of any twice-saved box nested inside it.
#[derive(Default)]
pub(super) struct AlternateFrame {
    branch: Option<DocxAlternateBranch>,
    seen_choice: bool,
    choice: Vec<usize>,
    fallback: Vec<usize>,
}

impl AlternateFrame {
    /// An `mc:Choice` or `mc:Fallback` opened (by local name).
    pub(super) fn enter(&mut self, local_name: &[u8]) {
        self.branch = match local_name {
            b"Choice" if !self.seen_choice => Some(DocxAlternateBranch::Choice),
            b"Choice" | b"Fallback" => Some(DocxAlternateBranch::Fallback),
            _ => return,
        };
        self.seen_choice |= local_name == b"Choice";
    }

    pub(super) fn leave(&mut self) {
        self.branch = None;
    }

    /// A paragraph closed inside this frame.
    pub(super) fn record(&mut self, ordinal: usize) {
        match self.branch {
            Some(DocxAlternateBranch::Choice) => self.choice.push(ordinal),
            Some(DocxAlternateBranch::Fallback) => self.fallback.push(ordinal),
            None => {}
        }
    }

    /// The `mc:AlternateContent` closed: label its paragraphs when both
    /// branches hold some. One branch alone is the only reading there is.
    ///
    /// A paragraph an inner frame already labelled belongs to a twice-saved
    /// box inside this one, so it has three other copies, not one: it is a
    /// fallback copy if either branch is a fallback, and it gets no twin, so
    /// edits to any of its copies refuse rather than reach only some.
    pub(super) fn finish(self, paragraphs: &mut [DocxParagraph]) {
        if self.choice.is_empty() || self.fallback.is_empty() {
            return;
        }
        let paired = self.choice.len() == self.fallback.len();
        for (branch, own, other) in [
            (DocxAlternateBranch::Choice, &self.choice, &self.fallback),
            (DocxAlternateBranch::Fallback, &self.fallback, &self.choice),
        ] {
            for (position, ordinal) in own.iter().enumerate() {
                if let Some(paragraph) = paragraphs.get_mut(*ordinal) {
                    paragraph.alternate = Some(match paragraph.alternate.take() {
                        Some(inner) => DocxAlternate {
                            branch: match branch {
                                DocxAlternateBranch::Choice => inner.branch,
                                DocxAlternateBranch::Fallback => branch,
                            },
                            twin_ordinal: None,
                        },
                        None => DocxAlternate {
                            branch,
                            twin_ordinal: paired.then(|| other[position]),
                        },
                    });
                }
            }
        }
    }
}

/// Why an edit to a twice-saved box whose copies are not alike is refused,
/// naming what differs.
fn legacy_copy_differs(property: &str) -> String {
    format!(
        "this text box is saved twice (a DrawingML copy and a legacy VML copy for older \
         readers) and the legacy copy differs from what Word shows (its {property}), so an \
         edit cannot reach both; edit it in Word"
    )
}

/// What `legacy_copy_differs` names when a paragraph has no twin.
const UNPAIRED: &str = "paragraphs, which do not pair one to one";
/// The property `copies_alike` names when the run texts differ.
const TEXT: &str = "text";

/// Whether two copies of a text-box paragraph read alike: the same runs
/// (text, character formatting, revisions, links), style, alignment,
/// layout, numbering and paragraph-mark revision. `Err` names the first property
/// that differs. Both a mirrored edit's precondition and its receipt check,
/// so an edit is refused up front for any difference the receipt would
/// catch after writing.
pub(super) fn copies_alike(a: &DocxParagraph, b: &DocxParagraph) -> Result<(), &'static str> {
    fn runs_differ<T: PartialEq>(
        a: &DocxParagraph,
        b: &DocxParagraph,
        key: impl Fn(&DocxRun) -> T,
    ) -> bool {
        a.runs.iter().map(&key).ne(b.runs.iter().map(&key))
    }
    [
        (runs_differ(a, b, |run| run.text.clone()), TEXT),
        (
            runs_differ(a, b, |run| {
                (
                    (run.bold, run.italic, run.underline, run.strike),
                    (run.font_family.clone(), run.font_size_half_points),
                    (run.color.clone(), run.highlight, run.vertical_align),
                )
            }),
            "character formatting",
        ),
        (
            runs_differ(a, b, |run| run.change.clone()),
            "tracked changes",
        ),
        (runs_differ(a, b, |run| run.hyperlink.clone()), "links"),
        // Any run property not named above.
        (a.runs != b.runs, "runs"),
        (a.style_id != b.style_id, "paragraph style"),
        (a.alignment != b.alignment, "alignment"),
        (a.layout != b.layout, "paragraph layout"),
        (
            (&a.numbering_id, a.numbering_level) != (&b.numbering_id, b.numbering_level),
            "list numbering",
        ),
        (a.mark_change != b.mark_change, "paragraph mark revision"),
    ]
    .into_iter()
    .find_map(|(differs, property)| differs.then_some(property))
    .map_or(Ok(()), Err)
}

/// How an edit meets a twice-saved text box. `Ok(None)`: it addresses no
/// such paragraph. `Ok(Some(twin))`: apply `twin` — the same operation aimed
/// at the legacy copy — beside it. `Err`: refused, and nothing is written.
pub(super) fn twin_edit(
    descriptor: &DocxDescriptor,
    edit: &DocxOperation,
) -> Result<Option<DocxOperation>, String> {
    let target = |anchor: &DocxAnchor| {
        super::resolve_anchor_in(descriptor, anchor)
            .ok()
            .map(|resolved| resolved.paragraph)
            .filter(|paragraph| paragraph.alternate.is_some())
    };
    let refuse = |paragraph: &DocxParagraph, what: &str| -> Result<Option<DocxOperation>, String> {
        Err(match paragraph.is_alternate_fallback() {
            true => legacy_copy_refusal(descriptor, paragraph),
            false => format!(
                "{what} in a text box saved twice (a DrawingML copy and a legacy VML copy for \
                 older readers) is not applied to the legacy copy, so it is refused; edit its \
                 text or character formatting here, or use Word"
            ),
        })
    };
    match edit {
        DocxOperation::SetParagraphText { anchor, .. }
        | DocxOperation::ReplaceTextRange { anchor, .. }
        | DocxOperation::InsertText { anchor, .. }
        | DocxOperation::InsertFormattedText { anchor, .. }
        | DocxOperation::FormatTextRange { anchor, .. }
        | DocxOperation::FormatParagraph { anchor, .. } => {
            let Some(paragraph) = target(anchor) else {
                return Ok(None);
            };
            if paragraph.is_alternate_fallback() {
                return Err(legacy_copy_refusal(descriptor, &paragraph));
            }
            // A new list takes its numbering from the paragraphs beside it,
            // which differ between the copies; the twins would number apart.
            // A level is list formatting too, and is refused with it.
            if matches!(edit, DocxOperation::FormatParagraph { format, .. }
                if format.list.is_some() || format.list_level.is_some())
            {
                return refuse(&paragraph, "list formatting");
            }
            let twin = paragraph
                .alternate
                .as_ref()
                .and_then(|alternate| alternate.twin_ordinal)
                .and_then(|ordinal| descriptor.paragraphs.get(ordinal))
                .ok_or_else(|| legacy_copy_differs(UNPAIRED))?;
            copies_alike(&paragraph, twin).map_err(legacy_copy_differs)?;
            Ok(Some(retarget(
                edit,
                DocxAnchor {
                    paragraph_id: twin.anchor.paragraph_id.clone(),
                    bookmark: None,
                    text: None,
                    ..anchor.clone()
                },
            )))
        }
        DocxOperation::SplitParagraph { anchor, .. }
        | DocxOperation::JoinParagraph { anchor }
        | DocxOperation::InsertBreak { anchor, .. }
        | DocxOperation::ReplaceImage { anchor, .. }
        | DocxOperation::SetImageProperties { anchor, .. }
        | DocxOperation::InsertHyperlink { anchor, .. }
        | DocxOperation::InsertNote { anchor, .. }
        | DocxOperation::InsertField { anchor, .. }
        | DocxOperation::DeleteParagraph { anchor }
        | DocxOperation::EditTable { anchor, .. }
        | DocxOperation::AddComment { anchor, .. }
        | DocxOperation::AddCommentTextRange { anchor, .. } => match target(anchor) {
            Some(paragraph) => refuse(&paragraph, edit.name()),
            None => Ok(None),
        },
        DocxOperation::ReplaceTextSpan { start, end, .. } => {
            match target(&start.anchor).or_else(|| target(&end.anchor)) {
                Some(paragraph) => refuse(&paragraph, edit.name()),
                None => Ok(None),
            }
        }
        DocxOperation::InsertImage { after, before, .. } => {
            match after.as_ref().or(before.as_ref()).and_then(target) {
                Some(paragraph) => refuse(&paragraph, edit.name()),
                None => Ok(None),
            }
        }
        DocxOperation::InsertParagraph { after, .. } | DocxOperation::InsertTable { after, .. } => {
            match after.as_ref().and_then(target) {
                Some(paragraph) => refuse(&paragraph, edit.name()),
                None => Ok(None),
            }
        }
        DocxOperation::AcceptChanges { scope, .. } | DocxOperation::RejectChanges { scope, .. } => {
            match scope.as_ref().and_then(target) {
                Some(paragraph) => refuse(&paragraph, "reviewing one paragraph's changes"),
                None => Ok(None),
            }
        }
        DocxOperation::ResolveChange { identity, .. } => {
            match change_paragraphs(descriptor, identity).find(|p| p.alternate.is_some()) {
                Some(paragraph) => refuse(paragraph, "resolving one change"),
                None => Ok(None),
            }
        }
        // It finds its own paragraphs and mirrors each text box itself,
        // refusing a scope on a legacy copy.
        DocxOperation::ReplaceAllText { .. }
        | DocxOperation::SetHeaderFooter { .. }
        | DocxOperation::SetHeaderFooterImage { .. }
        | DocxOperation::SetHeaderFooterOptions { .. }
        | DocxOperation::SetPageSetup { .. }
        | DocxOperation::DeleteComment { .. }
        | DocxOperation::ReplyComment { .. }
        | DocxOperation::SetCommentResolved { .. }
        | DocxOperation::PatchPart { .. } => Ok(None),
    }
}

/// The same operation, addressed to `twin`.
fn retarget(edit: &DocxOperation, twin: DocxAnchor) -> DocxOperation {
    let mut edit = edit.clone();
    if let DocxOperation::SetParagraphText { anchor, .. }
    | DocxOperation::ReplaceTextRange { anchor, .. }
    | DocxOperation::InsertText { anchor, .. }
    | DocxOperation::InsertFormattedText { anchor, .. }
    | DocxOperation::FormatTextRange { anchor, .. }
    | DocxOperation::FormatParagraph { anchor, .. } = &mut edit
    {
        *anchor = twin;
    }
    edit
}

/// After a mirrored edit, the reopened primary copy and its twin must read
/// alike (`copies_alike`).
pub(super) fn mirror_mismatch(reopened: &DocxDescriptor, primary: &DocxAnchor) -> Option<String> {
    let paragraph = reopened.paragraphs.iter().find(|paragraph| {
        paragraph.anchor.part == primary.part
            && paragraph.anchor.paragraph_id == primary.paragraph_id
    });
    let twin = paragraph
        .and_then(|paragraph| paragraph.alternate.as_ref())
        .filter(|alternate| alternate.branch == DocxAlternateBranch::Choice)
        .and_then(|alternate| alternate.twin_ordinal)
        .and_then(|ordinal| reopened.paragraphs.get(ordinal));
    let (Some(paragraph), Some(twin)) = (paragraph, twin) else {
        return Some("the edited text box is no longer paired with its legacy copy".into());
    };
    copies_alike(paragraph, twin)
        .err()
        .map(|property| match property {
            TEXT => format!(
                "the text box's legacy copy does not match the edited copy: it reads {:?} where \
                 the edited copy reads {:?}",
                twin.text, paragraph.text
            ),
            property => format!(
                "the text box's legacy copy does not match the edited copy: its {property} differs"
            ),
        })
}

pub(super) fn legacy_copy_refusal(
    descriptor: &DocxDescriptor,
    paragraph: &DocxParagraph,
) -> String {
    let primary = paragraph
        .alternate
        .as_ref()
        .and_then(|alternate| alternate.twin_ordinal)
        .and_then(|ordinal| descriptor.paragraphs.get(ordinal))
        .and_then(|twin| twin.anchor.paragraph_id.as_deref());
    match primary {
        Some(id) => format!(
            "this paragraph is the legacy VML copy of a text box, kept for older readers; edit \
             the primary copy, paragraph_id {id}, and the edit reaches both"
        ),
        None => format!(
            "this paragraph is the legacy VML copy of a text box; {}",
            legacy_copy_differs(UNPAIRED)
        ),
    }
}

/// The paragraphs a tracked change touches. Its ordinals count within its
/// own part, as the revision index walks one part at a time.
fn change_paragraphs<'a>(
    descriptor: &'a DocxDescriptor,
    identity: &'a DocxChangeIdentity,
) -> impl Iterator<Item = &'a DocxParagraph> {
    descriptor
        .tracked_changes
        .iter()
        .filter(move |change| &change.identity == identity)
        .flat_map(move |change| {
            change.paragraph_ordinals.iter().filter_map(move |ordinal| {
                descriptor
                    .paragraphs
                    .iter()
                    .filter(|paragraph| paragraph.anchor.part == change.identity.part)
                    .nth(*ordinal)
            })
        })
}
