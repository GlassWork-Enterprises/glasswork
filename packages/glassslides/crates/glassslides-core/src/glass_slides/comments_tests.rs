//! Review comments: legacy and modern comments read with their authors,
//! dates, replies, state and anchors; malformed and malicious comment parts
//! left out with warnings; and edits keeping comments byte-identical.
use super::limits::{MAX_COMMENT_CHARS, MAX_DECK_COMMENTS};
use super::structure_tests::{apply, delete, REPORT, SLIDE_1, SLIDE_2};
use super::*;
use crate::opc_package::{save_patched, PartPatches};

const LEGACY: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
const LEGACY_AUTHORS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentAuthors";
const MODERN: &str = "http://schemas.microsoft.com/office/2018/10/relationships/comments";
const MODERN_AUTHORS: &str = "http://schemas.microsoft.com/office/2018/10/relationships/authors";
const LEGACY_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.comments+xml";
const LEGACY_AUTHORS_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.commentAuthors+xml";
const MODERN_TYPE: &str = "application/vnd.ms-powerpoint.comments+xml";
const MODERN_AUTHORS_TYPE: &str = "application/vnd.ms-powerpoint.authors+xml";
const P: &str = r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
const P188: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p188="http://schemas.microsoft.com/office/powerpoint/2018/8/main""#;
const LEGACY_PART: &str = "ppt/comments/comment1.xml";
const MODERN_PART: &str = "ppt/comments/modernComment_100_1.xml";
const ADA: &str = "{1B2C3D4E-0000-4000-8000-000000000001}";
const BO: &str = "{1B2C3D4E-0000-4000-8000-000000000002}";

/// A part a test deck adds: its name, content type and XML.
type NewPart<'a> = (&'a str, &'a str, String);

/// report.pptx with `parts` added under content-type overrides, and each
/// `(owner, type, target)` relationship added to its owner.
fn deck(parts: &[NewPart], relationships: &[(&str, &str, &str)]) -> Vec<u8> {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let mut patches = PartPatches::new();
    let mut types = package.xml("[Content_Types].xml").unwrap().to_owned();
    for (name, content_type, xml) in parts {
        types = types.replace(
            "</Types>",
            &format!(r#"<Override PartName="/{name}" ContentType="{content_type}"/></Types>"#),
        );
        patches.insert((*name).into(), Some(xml.clone().into_bytes()));
    }
    patches.insert("[Content_Types].xml".into(), Some(types.into_bytes()));
    for (index, (owner, kind, target)) in relationships.iter().enumerate() {
        let rels = xml::relationship_part(owner);
        let source = patches
            .get(&rels)
            .and_then(Clone::clone)
            .map(|bytes| String::from_utf8(bytes).unwrap())
            .unwrap_or_else(|| package.xml(&rels).unwrap().to_owned());
        let added = source.replace(
            "</Relationships>",
            &format!(
                r#"<Relationship Id="rId9{index}" Type="{kind}" Target="{target}"/></Relationships>"#
            ),
        );
        patches.insert(rels, Some(added.into_bytes()));
    }
    save_patched(REPORT, &patches).unwrap()
}

fn open(bytes: Vec<u8>) -> SlidesDocument {
    SlidesDocument::open(bytes).unwrap()
}

fn legacy_authors(authors: &str) -> NewPart<'static> {
    (
        "ppt/commentAuthors.xml",
        LEGACY_AUTHORS_TYPE,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:cmAuthorLst {P}>{authors}</p:cmAuthorLst>"#
        ),
    )
}

fn legacy_author(id: u32, name: &str) -> String {
    format!(r#"<p:cmAuthor id="{id}" name="{name}" initials="X" lastIdx="1" clrIdx="{id}"/>"#)
}

/// A legacy comment; `parent` threads it as a reply, as PowerPoint 2013
/// and later write one.
fn legacy_cm(author: &str, idx: &str, dt: &str, text: &str, parent: Option<(u32, u32)>) -> String {
    let threading = parent.map_or(String::new(), |(author, idx)| {
        format!(
            r#"<p:extLst><p:ext uri="{{C676402C-5697-4E1C-873F-D02D1690AC5C}}"><p15:threadingInfo xmlns:p15="http://schemas.microsoft.com/office/powerpoint/2012/main" timeZoneBias="0"><p15:parentCm authorId="{author}" idx="{idx}"/></p15:threadingInfo></p:ext></p:extLst>"#
        )
    });
    format!(
        r#"<p:cm authorId="{author}" dt="{dt}" idx="{idx}"><p:pos x="10" y="10"/><p:text>{text}</p:text>{threading}</p:cm>"#
    )
}

fn legacy_comments(comments: &str) -> NewPart<'static> {
    (
        LEGACY_PART,
        LEGACY_TYPE,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:cmLst {P}>{comments}</p:cmLst>"#
        ),
    )
}

/// report.pptx with legacy `authors` and slide 1's legacy `comments`.
fn legacy_deck(authors: &str, comments: &str) -> Vec<u8> {
    deck(
        &[legacy_authors(authors), legacy_comments(comments)],
        &[
            ("ppt/presentation.xml", LEGACY_AUTHORS, "commentAuthors.xml"),
            (SLIDE_1, LEGACY, "../comments/comment1.xml"),
        ],
    )
}

fn modern_authors(authors: &str) -> NewPart<'static> {
    (
        "ppt/authors.xml",
        MODERN_AUTHORS_TYPE,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p188:authorLst {P188}>{authors}</p188:authorLst>"#
        ),
    )
}

fn modern_author(id: &str, name: &str) -> String {
    format!(
        r#"<p188:author id="{id}" name="{name}" initials="X" userId="{name}" providerId="None"/>"#
    )
}

/// A `txBody` with one paragraph per line of `text`.
fn body(text: &str) -> String {
    let paragraphs: String = text
        .split('\n')
        .map(|line| format!(r#"<a:p><a:r><a:rPr lang="en-US"/><a:t>{line}</a:t></a:r></a:p>"#))
        .collect();
    format!("<p188:txBody><a:bodyPr/><a:lstStyle/>{paragraphs}</p188:txBody>")
}

/// A moniker list naming slide 256 and then `objects` (`spMk id="4"`...).
fn on_object(list: &str, objects: &str) -> String {
    format!(
        r#"<ac:{list} xmlns:ac="http://schemas.microsoft.com/office/drawing/2013/main/command" xmlns:pc="http://schemas.microsoft.com/office/powerpoint/2013/main/command"><pc:docMk/><pc:sldMk cId="0" sldId="256"/>{objects}</ac:{list}>"#
    )
}

fn on_slide() -> String {
    r#"<pc:sldMkLst xmlns:pc="http://schemas.microsoft.com/office/powerpoint/2013/main/command"><pc:docMk/><pc:sldMk cId="0" sldId="256"/></pc:sldMkLst>"#.into()
}

fn modern_reply(id: &str, author: &str, created: &str, text: &str) -> String {
    format!(
        r#"<p188:reply id="{id}" authorId="{author}" created="{created}">{}</p188:reply>"#,
        body(text)
    )
}

/// A modern comment; `attributes` adds `status` or overrides nothing else.
fn modern_cm(
    id: &str,
    author: &str,
    created: &str,
    attributes: &str,
    moniker: &str,
    replies: &str,
    text: &str,
) -> String {
    let replies = if replies.is_empty() {
        String::new()
    } else {
        format!("<p188:replyLst>{replies}</p188:replyLst>")
    };
    format!(
        r#"<p188:cm id="{id}" authorId="{author}" created="{created}"{attributes}>{moniker}<p188:pos x="10" y="10"/>{replies}{}</p188:cm>"#,
        body(text)
    )
}

fn modern_comments(comments: &str) -> NewPart<'static> {
    (
        MODERN_PART,
        MODERN_TYPE,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p188:cmLst {P188}>{comments}</p188:cmLst>"#
        ),
    )
}

/// report.pptx with modern `authors` and slide 1's modern `comments`.
fn modern_deck(authors: &str, comments: &str) -> Vec<u8> {
    deck(
        &[modern_authors(authors), modern_comments(comments)],
        &[
            ("ppt/presentation.xml", MODERN_AUTHORS, "authors.xml"),
            (SLIDE_1, MODERN, "../comments/modernComment_100_1.xml"),
        ],
    )
}

fn both_authors() -> String {
    format!(
        "{}{}",
        modern_author(ADA, "Ada Reviewer"),
        modern_author(BO, "Bo Analyst")
    )
}

fn guid(n: u32) -> String {
    format!("{{AAAA{n:04X}-0000-4000-8000-000000000000}}")
}

/// A legacy deck: a thread with a reply, a two-line comment, and a reply
/// listed before the comment it answers.
fn legacy_review() -> Vec<u8> {
    legacy_deck(
        &format!(
            "{}{}",
            legacy_author(0, "Ada Reviewer"),
            legacy_author(1, "Bo Analyst")
        ),
        &[
            legacy_cm(
                "0",
                "1",
                "2026-09-28T10:15:30.000",
                "Check the Q3 number",
                None,
            ),
            legacy_cm(
                "1",
                "2",
                "2026-09-28T10:30:00.000",
                "Agreed; see slide 2",
                Some((1, 3)),
            ),
            legacy_cm(
                "1",
                "1",
                "2026-09-28T11:00:00.125",
                "Fixed in v2",
                Some((0, 1)),
            ),
            legacy_cm(
                "1",
                "3",
                "2026-09-28T09:00:00.000",
                "Source?\nCite the filing",
                None,
            ),
        ]
        .concat(),
    )
}

/// A modern deck: a thread on the rounded rectangle with a reply, a
/// resolved comment on the slide, and a text-range comment on the title.
fn modern_review() -> Vec<u8> {
    modern_deck(
        &both_authors(),
        &[
            modern_cm(
                &guid(1),
                ADA,
                "2026-09-28T10:15:30.000",
                "",
                &on_object("deMkLst", r#"<ac:spMk id="4" creationId="{00000000-0000-0000-0000-000000000004}"/>"#),
                &modern_reply(&guid(2), BO, "2026-09-28T11:00:00.000", "Fixed in v2"),
                "Check the Q3 number",
            ),
            modern_cm(
                &guid(3),
                BO,
                "2026-09-29T09:00:00.000Z",
                r#" status="resolved""#,
                &on_slide(),
                "",
                "Second note\nwith two lines",
            ),
            modern_cm(
                &guid(4),
                // Authors match whatever the case of their GUID's hex digits.
                &ADA.to_lowercase(),
                "2026-09-29T09:30:00.000-05:00",
                r#" status="closed""#,
                &on_object(
                    "txMkLst",
                    r#"<ac:spMk id="2" creationId="{00000000-0000-0000-0000-000000000002}"/><ac:txMk cp="0" len="5"><ac:context len="12" hash="1"/></ac:txMk>"#,
                ),
                "",
                "Shorter title",
            ),
        ]
        .concat(),
    )
}

fn anchor(shape_id: &str) -> Option<SlidesAnchor> {
    Some(SlidesAnchor {
        part: SLIDE_1.into(),
        shape_id: shape_id.into(),
    })
}

fn reply(id: &str, author: &str, created: &str, text: &str) -> SlideCommentReply {
    SlideCommentReply {
        id: id.into(),
        author: Some(author.into()),
        created: Some(created.into()),
        text: text.into(),
    }
}

/// `document`'s warnings on slide 1 and on the deck that report.pptx does
/// not raise.
fn comment_warnings(document: &SlidesDocument) -> Vec<&str> {
    let report = open(REPORT.to_vec());
    let baseline = &report.descriptor();
    let descriptor = document.descriptor();
    let slide = descriptor.slides[0]
        .warnings
        .iter()
        .filter(|warning| !baseline.slides[0].warnings.contains(warning));
    let deck = descriptor
        .warnings
        .iter()
        .filter(|warning| !baseline.warnings.contains(warning));
    slide.chain(deck).map(String::as_str).collect()
}

#[test]
fn legacy_comments_read_with_authors_dates_text_and_threaded_replies() {
    let document = open(legacy_review());
    let slide = &document.descriptor().slides[0];
    let thread = |id: &str, author: &str, created: &str, text: &str, replies| SlideComment {
        id: id.into(),
        format: SlideCommentFormat::Legacy,
        author: Some(author.into()),
        created: Some(created.into()),
        text: text.into(),
        anchor: None,
        status: None,
        replies,
    };
    assert_eq!(
        slide.comments,
        [
            thread(
                "0:1",
                "Ada Reviewer",
                "2026-09-28T10:15:30.000",
                "Check the Q3 number",
                vec![reply(
                    "1:1",
                    "Bo Analyst",
                    "2026-09-28T11:00:00.125",
                    "Fixed in v2"
                )],
            ),
            thread(
                "1:3",
                "Bo Analyst",
                "2026-09-28T09:00:00.000",
                "Source?\nCite the filing",
                vec![reply(
                    "1:2",
                    "Bo Analyst",
                    "2026-09-28T10:30:00.000",
                    "Agreed; see slide 2"
                )],
            ),
        ]
    );
    assert!(
        comment_warnings(&document).is_empty(),
        "{:?}",
        comment_warnings(&document)
    );
    assert!(document.descriptor().slides[1].comments.is_empty());
    assert!(document.descriptor().capabilities.comments);
    // Reading is deterministic: a second open reads the same comments.
    assert_eq!(
        open(legacy_review()).descriptor().slides[0].comments,
        slide.comments
    );
}

#[test]
fn modern_comments_read_with_replies_state_and_the_object_they_are_on() {
    let document = open(modern_review());
    let comments = &document.descriptor().slides[0].comments;
    let thread = |id: u32, author: &str, created: &str, text: &str| SlideComment {
        id: guid(id),
        format: SlideCommentFormat::Modern,
        author: Some(author.into()),
        created: Some(created.into()),
        text: text.into(),
        anchor: None,
        status: Some(SlideCommentStatus::Active),
        replies: Vec::new(),
    };
    assert_eq!(
        comments,
        &[
            SlideComment {
                anchor: anchor("4"),
                replies: vec![reply(
                    &guid(2),
                    "Bo Analyst",
                    "2026-09-28T11:00:00.000",
                    "Fixed in v2"
                )],
                ..thread(
                    1,
                    "Ada Reviewer",
                    "2026-09-28T10:15:30.000",
                    "Check the Q3 number"
                )
            },
            SlideComment {
                status: Some(SlideCommentStatus::Resolved),
                ..thread(
                    3,
                    "Bo Analyst",
                    "2026-09-29T09:00:00.000Z",
                    "Second note\nwith two lines"
                )
            },
            SlideComment {
                anchor: anchor("2"),
                status: Some(SlideCommentStatus::Closed),
                ..thread(
                    4,
                    "Ada Reviewer",
                    "2026-09-29T09:30:00.000-05:00",
                    "Shorter title"
                )
            },
        ]
    );
    assert!(
        comment_warnings(&document).is_empty(),
        "{:?}",
        comment_warnings(&document)
    );
}

#[test]
fn a_modern_comment_names_the_outermost_object_on_the_slide_or_none() {
    let spmk = |id: &str| format!(r#"<ac:spMk id="{id}"/>"#);
    let cases = [
        // A member of a group: its moniker list names the group first.
        (format!(r#"<ac:grpSpMk id="3"/>{}"#, spmk("9")), anchor("3")),
        (r#"<ac:picMk id="5"/>"#.to_owned(), anchor("5")),
        // Deleted since, or never on this slide.
        (spmk("77"), None),
        (spmk("not a number"), None),
        (String::new(), None),
    ];
    for (objects, expected) in cases {
        let comment = modern_cm(
            &guid(1),
            ADA,
            "2026-09-28T10:15:30",
            "",
            &on_object("deMkLst", &objects),
            "",
            "On it",
        );
        let document = open(modern_deck(&both_authors(), &comment));
        assert_eq!(
            document.descriptor().slides[0].comments[0].anchor,
            expected,
            "{objects}"
        );
    }
}

/// Deleting an object leaves the comments on it naming an id no object has;
/// a new object never takes that id, so they stay on the slide instead of
/// moving onto it.
#[test]
fn a_new_object_never_takes_an_id_a_comment_names() {
    let comment = |objects: &str| {
        modern_cm(
            &guid(1),
            ADA,
            "2026-09-28T10:15:30",
            "",
            &on_object("deMkLst", objects),
            "",
            "On it",
        )
    };
    let text_box = SlidesOperation::InsertTextBox {
        part: SLIDE_1.into(),
        rect: SlideRect {
            x: 72.0,
            y: 300.0,
            width: 288.0,
            height: 60.0,
            rotation: 0.0,
        },
        text: "New".into(),
        font_size: None,
    };
    // The comment is on the picture, the slide's highest id (5).
    let source = modern_deck(&both_authors(), &comment(r#"<ac:picMk id="5"/>"#));
    let (deleted, receipt) = apply(
        &source,
        vec![SlidesOperation::DeleteShape {
            anchor: anchor("5").unwrap(),
        }],
    )
    .unwrap();
    assert!(
        receipt.verification.checks[0].ends_with(
            "; 1 review comment attached to the deleted object now reads as on the slide"
        ),
        "{:?}",
        receipt.verification.checks
    );
    assert_eq!(deleted.descriptor().slides[0].comments[0].anchor, None);
    // A later transaction's source no longer holds id 5 anywhere but the
    // comment.
    let (inserted, receipt) = apply(deleted.source_bytes(), vec![text_box.clone()]).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(receipt.created_shapes, [anchor("6").unwrap()]);
    assert_eq!(inserted.descriptor().slides[0].comments[0].anchor, None);
    // A comment naming an object never on the slide, one past its highest
    // id, holds that id back from the first insert too.
    let (inserted, receipt) = apply(
        &modern_deck(&both_authors(), &comment(r#"<ac:spMk id="6"/>"#)),
        vec![text_box],
    )
    .unwrap();
    assert_eq!(receipt.created_shapes, [anchor("7").unwrap()]);
    assert_eq!(inserted.descriptor().slides[0].comments[0].anchor, None);
}

/// The comment parts LibreOffice 26.8.0.3 writes, verbatim, when it saves
/// `legacy_review()` as PPTX: authors out of id order, nine-digit
/// fractions, a line feed as `&#10;`, and every comment flat, renumbered and
/// without its threading.
#[test]
fn legacy_comments_as_libreoffice_writes_them_read() {
    let authors = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:cmAuthorLst xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cmAuthor id=\"1\" name=\"Bo Analyst\" initials=\"X\" lastIdx=\"3\" clrIdx=\"1\"/><p:cmAuthor id=\"0\" name=\"Ada Reviewer\" initials=\"X\" lastIdx=\"1\" clrIdx=\"0\"/></p:cmAuthorLst>";
    let comments = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:cmLst xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cm authorId=\"0\" dt=\"2026-09-28T10:15:30.000000000\" idx=\"1\"><p:pos x=\"0\" y=\"0\"/><p:text>Check the Q3 number</p:text></p:cm><p:cm authorId=\"1\" dt=\"2026-09-28T10:30:00.000000000\" idx=\"1\"><p:pos x=\"0\" y=\"0\"/><p:text>Agreed; see slide 2</p:text></p:cm><p:cm authorId=\"1\" dt=\"2026-09-28T11:00:00.125000000\" idx=\"2\"><p:pos x=\"0\" y=\"0\"/><p:text>Fixed in v2</p:text></p:cm><p:cm authorId=\"1\" dt=\"2026-09-28T09:00:00.000000000\" idx=\"3\"><p:pos x=\"0\" y=\"0\"/><p:text>Source?&#10;Cite the filing</p:text></p:cm></p:cmLst>";
    let document = open(deck(
        &[
            (
                "ppt/commentAuthors.xml",
                LEGACY_AUTHORS_TYPE,
                authors.into(),
            ),
            (LEGACY_PART, LEGACY_TYPE, comments.into()),
        ],
        &[
            ("ppt/presentation.xml", LEGACY_AUTHORS, "commentAuthors.xml"),
            (SLIDE_1, LEGACY, "../comments/comment1.xml"),
        ],
    ));
    let read: Vec<_> = document.descriptor().slides[0]
        .comments
        .iter()
        .map(|comment| {
            assert!(comment.replies.is_empty());
            (
                comment.id.as_str(),
                comment.author.as_deref(),
                comment.created.as_deref(),
                comment.text.as_str(),
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            (
                "0:1",
                Some("Ada Reviewer"),
                Some("2026-09-28T10:15:30.000000000"),
                "Check the Q3 number"
            ),
            (
                "1:1",
                Some("Bo Analyst"),
                Some("2026-09-28T10:30:00.000000000"),
                "Agreed; see slide 2"
            ),
            (
                "1:2",
                Some("Bo Analyst"),
                Some("2026-09-28T11:00:00.125000000"),
                "Fixed in v2"
            ),
            (
                "1:3",
                Some("Bo Analyst"),
                Some("2026-09-28T09:00:00.000000000"),
                "Source?\nCite the filing"
            ),
        ]
    );
    assert!(comment_warnings(&document).is_empty());
}

#[test]
fn unreadable_comment_parts_warn_and_never_refuse_the_open() {
    let not_a_list = format!(r#"<p:sld {P}/>"#);
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (
            deck(&[], &[(SLIDE_1, LEGACY, "../comments/comment9.xml")]),
            "Comments are not read: ppt/comments/comment9.xml is missing or is not XML",
        ),
        (
            deck(&[], &[(SLIDE_1, MODERN, "../../../../escape.xml")]),
            "Comments are not read: Package relationship escapes its root",
        ),
        (
            deck(
                &[(LEGACY_PART, LEGACY_TYPE, "<p:cmLst><p:cm>".into())],
                &[(SLIDE_1, LEGACY, "../comments/comment1.xml")],
            ),
            "Comments are not read: ppt/comments/comment1.xml: ",
        ),
        (
            deck(
                &[(LEGACY_PART, LEGACY_TYPE, not_a_list.clone())],
                &[(SLIDE_1, LEGACY, "../comments/comment1.xml")],
            ),
            "Comments in ppt/comments/comment1.xml are not read: it is not a comment list",
        ),
        (
            deck(
                &[("ppt/authors.xml", MODERN_AUTHORS_TYPE, not_a_list)],
                &[("ppt/presentation.xml", MODERN_AUTHORS, "authors.xml")],
            ),
            "Comment authors in ppt/authors.xml are not read: it is not an author list",
        ),
        (
            deck(
                &[],
                &[("ppt/presentation.xml", LEGACY_AUTHORS, "commentAuthors.xml")],
            ),
            "Comment authors are not read: ppt/commentAuthors.xml is missing or is not XML",
        ),
    ];
    for (bytes, expected) in cases {
        let document = open(bytes);
        assert!(document.descriptor().slides[0].comments.is_empty());
        let warnings = comment_warnings(&document);
        assert!(
            warnings.iter().any(|warning| warning.starts_with(expected)),
            "{expected:?} not in {warnings:?}"
        );
    }
    // An external comments relationship names no part in the package: it
    // is not read, and says nothing. (The target smuggles in TargetMode.)
    let external = open(deck(
        &[],
        &[(
            SLIDE_1,
            LEGACY,
            r#"https://example.com/comments.xml" TargetMode="External"#,
        )],
    ));
    assert!(external.descriptor().slides[0].comments.is_empty());
    assert!(comment_warnings(&external).is_empty());
}

#[test]
fn malicious_comment_identities_are_left_out_with_a_warning() {
    let long = format!("{{{}}}", "A".repeat(100_000));
    let comments = [
        modern_cm(
            &guid(1),
            ADA,
            "2026-09-28T10:15:30",
            "",
            &on_slide(),
            "",
            "Kept",
        ),
        // Not GUIDs: a near miss, the wrong length, no braces, and huge.
        modern_cm(
            "{AAAA0002-0000-4000-8000-00000000000G}",
            ADA,
            "",
            "",
            &on_slide(),
            "",
            "Bad hex",
        ),
        modern_cm(
            "{AAAA0002-0000-4000-8000-0000000000}",
            ADA,
            "",
            "",
            &on_slide(),
            "",
            "Short",
        ),
        modern_cm(
            "AAAA0002-0000-4000-8000-000000000000",
            ADA,
            "",
            "",
            &on_slide(),
            "",
            "Bare",
        ),
        modern_cm(&long, ADA, "", "", &on_slide(), "", "Huge"),
        // A repeated comment id, and a reply repeating a comment's.
        modern_cm(&guid(1), ADA, "", "", &on_slide(), "", "Again"),
        modern_cm(
            &guid(3),
            // An author the list does not name, and one that is no GUID.
            "{FFFFFFFF-0000-4000-8000-000000000000}",
            // Not dateTimes: no seconds, a bad zone, a ten-digit fraction.
            "2026-09-28T10:15",
            r#" status="pending""#,
            &on_slide(),
            &[
                modern_reply(&guid(1), BO, "2026-09-28T10:15:30", "Echo"),
                modern_reply("{bad}", BO, "", "Bad reply"),
                modern_reply(
                    &guid(4),
                    "Bo Analyst",
                    "2026-09-28T10:15:30+5:00",
                    "No GUID author",
                ),
                modern_reply(&guid(5), BO, "2026-09-28T10:15:30.1234567890", "Ten digits"),
            ]
            .concat(),
            "Unknown author",
        ),
    ]
    .concat();
    let authors = [
        modern_author(ADA, "Ada Reviewer"),
        // Repeated ids keep their first name; a malformed id is skipped.
        modern_author(&ADA.to_lowercase(), "Impostor"),
        modern_author("{nope}", "Nobody"),
        modern_author("{nope}", "Nobody again"),
        modern_author(BO, "Bo Analyst"),
    ]
    .concat();
    let document = open(modern_deck(&authors, &comments));
    let read = &document.descriptor().slides[0].comments;
    assert_eq!(
        read.iter()
            .map(|comment| comment.text.as_str())
            .collect::<Vec<_>>(),
        ["Kept", "Unknown author"]
    );
    assert_eq!(read[0].author.as_deref(), Some("Ada Reviewer"));
    let unknown = &read[1];
    assert_eq!(
        (
            unknown.author.as_deref(),
            unknown.created.as_deref(),
            unknown.status
        ),
        (None, None, None)
    );
    let replies: Vec<_> = unknown
        .replies
        .iter()
        .map(|reply| {
            (
                reply.text.as_str(),
                reply.author.as_deref(),
                reply.created.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        replies,
        [
            ("No GUID author", None, None),
            ("Ten digits", Some("Bo Analyst"), None),
        ]
    );
    let mut warnings = comment_warnings(&document);
    warnings.sort_unstable();
    assert_eq!(
        warnings,
        [
            "A comment is not read: its id is not a GUID",
            "A comment is not read: its id is not a GUID",
            "A comment is not read: its id is not a GUID",
            "A comment is not read: its id is not a GUID",
            "A reply is not read: its id is not a GUID",
            &format!(
                "A second comment {} is not read: comment ids must be unique",
                guid(1)
            ),
            &format!(
                "A second reply {} is not read: comment ids must be unique",
                guid(1)
            ),
            "Comment authors in ppt/authors.xml repeat 1 id; each keeps its first name",
            &format!("Comment {} has a status GlassSlides does not read", guid(3)),
        ]
    );
    // Nothing quotes the huge id back.
    assert!(warnings.iter().all(|warning| warning.len() < 200));
}

/// Legacy comments with malformed and repeated identities and parent
/// cycles.
fn hostile_legacy() -> Vec<u8> {
    let comments = [
        legacy_cm("0", "1", "2026-09-28T10:15:30", "Kept", None),
        // Not unsignedInts: negative, hex, empty, signed, past u32.
        legacy_cm("-1", "2", "", "Negative", None),
        legacy_cm("0x1", "2", "", "Hex", None),
        legacy_cm("", "2", "", "Empty", None),
        legacy_cm("0", "+2", "", "Signed", None),
        legacy_cm("0", "4294967296", "", "Overflow", None),
        // A repeated identity, also written with a leading zero.
        legacy_cm("0", "1", "", "Again", None),
        legacy_cm("00", "1", "", "Zero-padded", None),
        // A cycle, a comment naming itself and one naming a missing parent:
        // each starts its own thread.
        legacy_cm("0", "3", "", "Cycle A", Some((0, 4))),
        legacy_cm("0", "4", "", "Cycle B", Some((0, 3))),
        legacy_cm("0", "5", "", "Self", Some((0, 5))),
        legacy_cm("0", "6", "", "Orphan", Some((9, 9))),
        // A reply to a reply threads under nothing it can reach.
        legacy_cm("0", "7", "", "Reply to orphan", Some((0, 6))),
    ]
    .concat();
    legacy_deck(&legacy_author(0, "Ada Reviewer"), &comments)
}

#[test]
fn malicious_legacy_comment_numbers_and_threads_are_contained() {
    let document = open(hostile_legacy());
    let read: Vec<_> = document.descriptor().slides[0]
        .comments
        .iter()
        .map(|comment| {
            (
                comment.text.as_str(),
                comment
                    .replies
                    .iter()
                    .map(|reply| reply.text.as_str())
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            ("Kept", vec![]),
            ("Cycle A", vec![]),
            ("Cycle B", vec![]),
            ("Self", vec![]),
            ("Orphan", vec!["Reply to orphan"]),
        ]
    );
    let warnings = comment_warnings(&document);
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| **warning
                == "A legacy comment is not read: its authorId and idx are not both numbers")
            .count(),
        5,
        "{warnings:?}"
    );
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| **warning
                == "A second legacy comment 0:1 is not read: comment ids must be unique")
            .count(),
        2,
        "{warnings:?}"
    );
}

#[test]
fn a_comment_part_two_relationships_name_is_read_once() {
    let document = open(deck(
        &[
            legacy_authors(&legacy_author(0, "Ada Reviewer")),
            legacy_comments(&legacy_cm("0", "1", "", "Once", None)),
        ],
        &[
            ("ppt/presentation.xml", LEGACY_AUTHORS, "commentAuthors.xml"),
            (SLIDE_1, LEGACY, "../comments/comment1.xml"),
            (SLIDE_1, LEGACY, "/ppt/comments/comment1.xml"),
        ],
    ));
    assert_eq!(document.descriptor().slides[0].comments.len(), 1);
    assert!(comment_warnings(&document).is_empty());
}

#[test]
fn comment_bounds_hold_at_their_limits() {
    // The deck budget counts comments and replies: at it, all are read.
    let comments = |count: usize| -> String {
        (0..count)
            .map(|index| legacy_cm("0", &index.to_string(), "", "Note", None))
            .collect()
    };
    let author = legacy_author(0, "Ada Reviewer");
    let at = open(legacy_deck(&author, &comments(MAX_DECK_COMMENTS)));
    assert_eq!(at.descriptor().slides[0].comments.len(), MAX_DECK_COMMENTS);
    assert!(comment_warnings(&at).is_empty());
    let past = open(legacy_deck(&author, &comments(MAX_DECK_COMMENTS + 2)));
    assert_eq!(
        past.descriptor().slides[0].comments.len(),
        MAX_DECK_COMMENTS
    );
    assert_eq!(
        comment_warnings(&past),
        [format!(
            "2 comments and replies on this slide are not read: the deck is past {MAX_DECK_COMMENTS} comments and replies"
        )]
    );
    // A modern reply spends the budget too, across slides.
    let modern = modern_cm(
        &guid(1),
        ADA,
        "",
        "",
        &on_slide(),
        &modern_reply(&guid(2), BO, "", "Over"),
        "Thread",
    );
    let spent = deck(
        &[
            legacy_authors(&author),
            legacy_comments(&comments(MAX_DECK_COMMENTS - 1)),
            modern_authors(&both_authors()),
            (
                "ppt/comments/modernComment_101_1.xml",
                MODERN_TYPE,
                modern_comments(&modern).2,
            ),
        ],
        &[
            ("ppt/presentation.xml", LEGACY_AUTHORS, "commentAuthors.xml"),
            ("ppt/presentation.xml", MODERN_AUTHORS, "authors.xml"),
            (SLIDE_1, LEGACY, "../comments/comment1.xml"),
            (SLIDE_2, MODERN, "../comments/modernComment_101_1.xml"),
        ],
    );
    let spent = open(spent);
    let second = &spent.descriptor().slides[1];
    assert_eq!(second.comments.len(), 1);
    assert!(second.comments[0].replies.is_empty());
    assert!(second.warnings.iter().any(|warning| warning
        .starts_with("1 comment or reply on this slide is not read: the deck is past")));

    // Text and author names are cut at MAX_COMMENT_CHARS characters.
    let fits = "é".repeat(MAX_COMMENT_CHARS);
    let over = format!("{fits}x");
    let document = open(legacy_deck(
        &format!("{}{}", legacy_author(0, &fits), legacy_author(1, &over)),
        &[
            legacy_cm("0", "1", "", &fits, None),
            legacy_cm("1", "1", "", &over, None),
        ]
        .concat(),
    ));
    let read = &document.descriptor().slides[0].comments;
    assert_eq!(read[0].text, fits);
    assert_eq!(read[0].author.as_deref(), Some(fits.as_str()));
    assert_eq!(read[1].text, fits);
    assert_eq!(read[1].author.as_deref(), Some(fits.as_str()));
    assert_eq!(
        comment_warnings(&document),
        [
            format!("1 comment text is cut at {MAX_COMMENT_CHARS} characters"),
            format!("1 comment author name is cut at {MAX_COMMENT_CHARS} characters"),
        ]
    );
}

#[test]
fn edits_keep_comment_parts_byte_identical_and_receipts_leave_comments_out() {
    let source = legacy_review();
    let document = open(source.clone());
    let comments = document.descriptor().slides[0].comments.clone();
    let title = document.descriptor().slides[0].shapes[0].anchor.clone();
    let transaction = SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Comments test".into()),
        edits: vec![SlidesOperation::SetText {
            anchor: title,
            text: "Retitled".into(),
        }],
    };
    let (edited, receipt) = document.apply(&transaction).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(edited.descriptor().slides[0].comments, comments);
    assert!(receipt
        .before
        .iter()
        .chain(&receipt.after)
        .all(|slide| slide.comments.is_empty()));
    let before = Package::open(&source, LIMITS).unwrap();
    let after = Package::open(edited.source_bytes(), LIMITS).unwrap();
    for part in [LEGACY_PART, "ppt/commentAuthors.xml"] {
        assert_eq!(before.part(part), after.part(part), "{part}");
    }
    // Replay of the same transaction writes the same bytes.
    let (replayed, _) = open(source.clone()).apply(&transaction).unwrap();
    assert_eq!(replayed.source_bytes(), edited.source_bytes());

    // Deleting the other slide keeps these comments; deleting this one
    // leaves its comments part in the file, unreferenced.
    let (kept, _) = apply(&source, vec![delete(SLIDE_2)]).unwrap();
    assert_eq!(kept.descriptor().slides[0].comments, comments);
    let (removed, receipt) = apply(&source, vec![delete(SLIDE_1)]).unwrap();
    assert!(removed.descriptor().slides[0].comments.is_empty());
    assert!(receipt
        .retained_unreferenced_parts
        .iter()
        .any(|part| part == LEGACY_PART));
}

#[test]
fn comment_decks_export_for_the_libreoffice_probe() {
    let decks = [
        ("comments-legacy.pptx", legacy_review()),
        ("comments-modern.pptx", modern_review()),
        ("comments-hostile-legacy.pptx", hostile_legacy()),
    ];
    for (name, bytes) in decks {
        let document = open(bytes);
        let slides: Vec<_> = document
            .descriptor()
            .slides
            .iter()
            .map(|slide| serde_json::json!({"part": slide.part, "comments": slide.comments}))
            .collect();
        assert!(slides
            .iter()
            .any(|slide| slide["comments"].as_array().is_some_and(|c| !c.is_empty())));
        if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
            let path = std::path::Path::new(&directory).join(name);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(&path, document.source_bytes()).unwrap();
            std::fs::write(
                path.with_extension("comments.json"),
                serde_json::to_string_pretty(&slides).unwrap(),
            )
            .unwrap();
        }
    }
}
