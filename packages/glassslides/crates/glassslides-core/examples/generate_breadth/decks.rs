//! The breadth corpus: one deck per object class `docs/compatibility.md`
//! names beyond what `report.pptx` holds, each built from the creation
//! template (`assets/template.pptx`) by part patches.
//!
//! Shared by the `generate_breadth` example, which writes the decks, and by
//! `src/glass_slides/corpus_tests.rs`, which rebuilds them and fails when a
//! committed deck differs. Only the standard library and `glass_opc` are
//! used, so `Cargo.lock` pins every byte: `save_patched` stores the
//! template's untouched entries as they are and deflates the rest with the
//! pinned zip, flate2 and zlib-rs, at a fixed timestamp.
//!
//! Every payload a real application would author (VBA, media, an embedded
//! workbook, font, OLE object or SmartArt drawing) is inert text that says
//! it is synthetic: these decks test package wiring and retention, not the
//! payloads themselves.

use glass_opc::{save_patched, Package, PackageLimits, PartPatches};

const TEMPLATE: &[u8] = include_bytes!("../../assets/template.pptx");
const LIMITS: PackageLimits = PackageLimits {
    max_source_bytes: 16 << 20,
    max_parts: 1_000,
    max_part_bytes: 16 << 20,
    max_expanded_bytes: 64 << 20,
};

const CONTENT_TYPES: &str = "[Content_Types].xml";
const PRESENTATION: &str = "ppt/presentation.xml";
const SLIDE1: &str = "ppt/slides/slide1.xml";
const OFFICE_RELATIONSHIPS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PPTX_MAIN: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";
const SLIDE_TYPE: &str = "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
const P14: &str = "http://schemas.microsoft.com/office/powerpoint/2010/main";

/// A 1x1 red PNG: the media posters' and icons' picture.
const PIXEL_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0, 3, 1,
    1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

/// Every breadth deck by file name, in file-name order.
pub fn all() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("animations.pptx", animations()),
        ("charts.pptx", charts()),
        ("cjk-rtl.pptx", cjk_rtl()),
        ("comments-legacy.pptx", comments_legacy()),
        ("comments-modern.pptx", comments_modern()),
        ("embedded-font.pptx", embedded_font()),
        ("groups-connectors.pptx", groups_connectors()),
        ("inherited.pptx", inherited()),
        ("large-deck.pptx", large_deck()),
        ("macro-wired.pptm", macro_wired()),
        ("media.pptx", media()),
        ("ole-smartart.pptx", ole_smartart()),
        ("sections.pptx", sections()),
        ("template.potx", template_potx()),
    ]
}

/// The template with part patches. Every edit must change its part, so a
/// template change that moves a patched string fails the build of the deck
/// instead of silently dropping a class.
struct Deck {
    template: Package,
    patches: PartPatches,
    slides: usize,
}

impl Deck {
    fn new() -> Self {
        Self {
            template: Package::open(TEMPLATE, LIMITS).expect("the creation template opens"),
            patches: PartPatches::new(),
            slides: 1,
        }
    }

    /// The part's text as patched so far.
    fn text(&self, part: &str) -> String {
        match self.patches.get(part) {
            Some(Some(bytes)) => String::from_utf8(bytes.clone()).expect("patched XML is UTF-8"),
            _ => self
                .template
                .xml(part)
                .unwrap_or_else(|error| panic!("template part {part}: {error:?}"))
                .to_owned(),
        }
    }

    fn put(&mut self, part: &str, bytes: impl Into<Vec<u8>>) {
        self.patches.insert(part.to_owned(), Some(bytes.into()));
    }

    /// Replaces the one occurrence of `from` in `part`.
    fn replace(&mut self, part: &str, from: &str, to: &str) {
        let text = self.text(part);
        assert_eq!(
            text.matches(from).count(),
            1,
            "{part} must hold {from:?} exactly once"
        );
        self.put(part, text.replacen(from, to, 1));
    }

    /// A new part with its own content-type override.
    fn add(&mut self, part: &str, content_type: &str, bytes: impl Into<Vec<u8>>) {
        assert!(
            !self.template.has_part(part) && !self.patches.contains_key(part),
            "{part} already exists"
        );
        self.put(part, bytes);
        self.replace(
            CONTENT_TYPES,
            "</Types>",
            &format!(r#"<Override PartName="/{part}" ContentType="{content_type}"/></Types>"#),
        );
    }

    /// A content type for every part with `extension`. The content-types
    /// schema takes defaults and overrides in any order.
    fn add_default(&mut self, extension: &str, content_type: &str) {
        self.replace(
            CONTENT_TYPES,
            "</Types>",
            &format!(r#"<Default Extension="{extension}" ContentType="{content_type}"/></Types>"#),
        );
    }

    /// A relationship from `source`; `kind` is a full type URI, or a name in
    /// the Office relationships namespace.
    fn relate(&mut self, source: &str, id: &str, kind: &str, target: &str) {
        let kind = if kind.contains("://") {
            kind.to_owned()
        } else {
            format!("{OFFICE_RELATIONSHIPS}/{kind}")
        };
        let (directory, file) = source.rsplit_once('/').unwrap_or(("", source));
        let rels = if directory.is_empty() {
            format!("_rels/{file}.rels")
        } else {
            format!("{directory}/_rels/{file}.rels")
        };
        let relationship =
            format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"/></Relationships>"#);
        if self.template.has_part(&rels) || self.patches.contains_key(&rels) {
            self.replace(&rels, "</Relationships>", &relationship);
        } else {
            self.put(
                &rels,
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{relationship}"#
                ),
            );
        }
    }

    /// Slide 1's objects, on layout `layout` (`slideLayoutN.xml`); its
    /// speaker notes stay.
    fn first_slide(&mut self, layout: u32, tree: &str, tail: &str) {
        self.put(SLIDE1, slide(tree, tail));
        if layout != 2 {
            self.replace(
                "ppt/slides/_rels/slide1.xml.rels",
                "slideLayout2.xml",
                &format!("slideLayout{layout}.xml"),
            );
        }
    }

    /// A new slide at the end of the deck, on layout `layout`, without notes.
    fn add_slide(&mut self, layout: u32, tree: &str) {
        self.slides += 1;
        let number = self.slides;
        let part = format!("ppt/slides/slide{number}.xml");
        self.add(&part, SLIDE_TYPE, slide(tree, ""));
        self.relate(
            &part,
            "rId1",
            "slideLayout",
            &format!("../slideLayouts/slideLayout{layout}.xml"),
        );
        let id = format!("rIdSlide{number}");
        self.relate(
            PRESENTATION,
            &id,
            "slide",
            &format!("slides/slide{number}.xml"),
        );
        self.replace(
            PRESENTATION,
            "</p:sldIdLst>",
            &format!(
                r#"<p:sldId id="{}" r:id="{id}"/></p:sldIdLst>"#,
                255 + number
            ),
        );
    }

    fn finish(self) -> Vec<u8> {
        save_patched(TEMPLATE, &self.patches).expect("the patched template saves")
    }
}

fn slide(tree: &str, tail: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{tree}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>{tail}</p:sld>"#
    )
}

/// A box's offset and extent, in EMU.
fn bounds(x: i64, y: i64, cx: i64, cy: i64) -> String {
    format!(r#"<a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/>"#)
}

fn xfrm(x: i64, y: i64, cx: i64, cy: i64) -> String {
    format!("<a:xfrm>{}</a:xfrm>", bounds(x, y, cx, cy))
}

/// A run of `text`; `attributes` (with a leading space) and `children` are
/// its `a:rPr`'s.
fn run(attributes: &str, children: &str, text: &str) -> String {
    if children.is_empty() {
        format!(r#"<a:r><a:rPr{attributes}/><a:t>{text}</a:t></a:r>"#)
    } else {
        format!(r#"<a:r><a:rPr{attributes}>{children}</a:rPr><a:t>{text}</a:t></a:r>"#)
    }
}

/// An English run without properties of its own.
fn plain(text: &str) -> String {
    run(r#" lang="en-US""#, "", text)
}

/// A paragraph: `properties` is its `a:pPr` element, or empty.
fn paragraph(properties: &str, runs: &str) -> String {
    format!("<a:p>{properties}{runs}</a:p>")
}

/// A placeholder without its own transform: it inherits its layout's box.
fn placeholder(id: u32, name: &str, ph: &str, paragraphs: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/>{paragraphs}</p:txBody></p:sp>"#
    )
}

fn title(text: &str) -> String {
    placeholder(
        2,
        "Title 1",
        r#"<p:ph type="title"/>"#,
        &paragraph("", &plain(text)),
    )
}

/// A preset shape with its own box and text.
fn shape(id: u32, name: &str, preset: &str, xfrm: &str, text: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{xfrm}<a:prstGeom prst="{preset}"><a:avLst/></a:prstGeom><a:solidFill><a:schemeClr val="accent1"/></a:solidFill></p:spPr><p:txBody><a:bodyPr rtlCol="0" anchor="ctr"/><a:lstStyle/>{}</p:txBody></p:sp>"#,
        paragraph(r#"<a:pPr algn="ctr"/>"#, &plain(text))
    )
}

/// A graphic frame at `bounds` holding `data` under the `uri` it names.
fn graphic_frame(id: u32, name: &str, bounds: &str, uri: &str, data: &str) -> String {
    format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{id}" name="{name}"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm>{bounds}</p:xfrm><a:graphic><a:graphicData uri="{uri}">{data}</a:graphicData></a:graphic></p:graphicFrame>"#
    )
}

/// Inert bytes standing in for a payload a real application would author.
fn inert(what: &str) -> Vec<u8> {
    format!("GlassSlides breadth corpus: inert {what}, synthetic package wiring only.\n")
        .into_bytes()
}

/// A title and a body whose text an animation fades in on click, under a
/// fade transition: `p:transition` and `p:timing` name the body by id.
fn animations() -> Vec<u8> {
    let mut deck = Deck::new();
    let body = placeholder(
        3,
        "Content Placeholder 2",
        r#"<p:ph idx="1"/>"#,
        &paragraph("", &plain("Appears on click")),
    );
    let effect = r#"<p:par><p:cTn id="5" presetID="10" presetClass="entr" presetSubtype="0" fill="hold" grpId="0" nodeType="clickEffect"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst><p:set><p:cBhvr><p:cTn id="6" dur="1" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst></p:cTn><p:tgtEl><p:spTgt spid="3"/></p:tgtEl><p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="visible"/></p:to></p:set><p:animEffect transition="in" filter="fade"><p:cBhvr><p:cTn id="7" dur="500"/><p:tgtEl><p:spTgt spid="3"/></p:tgtEl></p:cBhvr></p:animEffect></p:childTnLst></p:cTn></p:par>"#;
    let timing = format!(
        r#"<p:transition spd="med"><p:fade/></p:transition><p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst><p:par><p:cTn id="3" fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="4" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{effect}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn><p:prevCondLst><p:cond evt="onPrev" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:prevCondLst><p:nextCondLst><p:cond evt="onNext" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:nextCondLst></p:seq></p:childTnLst></p:cTn></p:par></p:tnLst><p:bldLst><p:bldP spid="3" grpId="0"/></p:bldLst></p:timing>"#
    );
    deck.first_slide(2, &format!("{}{body}", title("Animated slide")), &timing);
    deck.finish()
}

/// A chart part with one series of `values` over `categories`; `plot` wraps
/// the series as a bar or pie plot.
fn chart_part(
    title: &str,
    series: &str,
    categories: &[&str],
    values: &[f64],
    plot: impl Fn(&str) -> String,
) -> String {
    let points = |items: Vec<String>| -> String {
        items
            .iter()
            .enumerate()
            .map(|(index, value)| format!(r#"<c:pt idx="{index}"><c:v>{value}</c:v></c:pt>"#))
            .collect()
    };
    let count = categories.len();
    let last = count + 1;
    let categories = points(categories.iter().map(|item| item.to_string()).collect());
    let values = points(values.iter().map(|item| item.to_string()).collect());
    let series = format!(
        r#"<c:ser><c:idx val="0"/><c:order val="0"/><c:tx><c:strRef><c:f>Sheet1!$B$1</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>{series}</c:v></c:pt></c:strCache></c:strRef></c:tx><c:cat><c:strRef><c:f>Sheet1!$A$2:$A${last}</c:f><c:strCache><c:ptCount val="{count}"/>{categories}</c:strCache></c:strRef></c:cat><c:val><c:numRef><c:f>Sheet1!$B$2:$B${last}</c:f><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val="{count}"/>{values}</c:numCache></c:numRef></c:val></c:ser>"#
    );
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><c:date1904 val="0"/><c:roundedCorners val="0"/><c:chart><c:title><c:tx><c:rich><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US"/><a:t>{title}</a:t></a:r></a:p></c:rich></c:tx><c:overlay val="0"/></c:title><c:autoTitleDeleted val="0"/><c:plotArea><c:layout/>{}</c:plotArea><c:legend><c:legendPos val="r"/><c:overlay val="0"/></c:legend><c:plotVisOnly val="1"/></c:chart><c:externalData r:id="rId1"><c:autoUpdate val="0"/></c:externalData></c:chartSpace>"#,
        plot(&series)
    )
}

/// Native bar and pie charts (`c:chart` graphic frames), each with its chart
/// part and an embedded workbook that is inert bytes, not a workbook.
fn charts() -> Vec<u8> {
    let mut deck = Deck::new();
    let bar = chart_part(
        "Revenue by quarter",
        "Revenue",
        &["Q1", "Q2", "Q3", "Q4"],
        &[12.0, 15.5, 9.0, 18.25],
        |series| {
            format!(
                r#"<c:barChart><c:barDir val="col"/><c:grouping val="clustered"/><c:varyColors val="0"/>{series}<c:gapWidth val="150"/><c:axId val="1001"/><c:axId val="1002"/></c:barChart><c:catAx><c:axId val="1001"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="b"/><c:crossAx val="1002"/></c:catAx><c:valAx><c:axId val="1002"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="l"/><c:crossAx val="1001"/></c:valAx>"#
            )
        },
    );
    let pie = chart_part(
        "Revenue mix",
        "Share",
        &["Hardware", "Software", "Services"],
        &[45.0, 35.0, 20.0],
        |series| {
            format!(
                r#"<c:pieChart><c:varyColors val="1"/>{series}<c:firstSliceAng val="0"/></c:pieChart>"#
            )
        },
    );
    deck.add_default(
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    );
    let chart_type = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
    let mut frames = String::new();
    for (index, (name, xml, x)) in [
        ("Revenue Chart", bar, 457_200),
        ("Mix Chart", pie, 4_754_880),
    ]
    .into_iter()
    .enumerate()
    {
        let number = index + 1;
        let part = format!("ppt/charts/chart{number}.xml");
        deck.add(&part, chart_type, xml);
        let workbook = format!("ppt/embeddings/Microsoft_Excel_Worksheet{number}.xlsx");
        deck.put(&workbook, inert("embedded workbook (not a spreadsheet)"));
        deck.relate(
            &part,
            "rId1",
            "package",
            &format!("../embeddings/Microsoft_Excel_Worksheet{number}.xlsx"),
        );
        let id = format!("rIdChart{number}");
        deck.relate(
            SLIDE1,
            &id,
            "chart",
            &format!("../charts/chart{number}.xml"),
        );
        frames.push_str(&graphic_frame(
            3 + index as u32,
            name,
            &bounds(x, 1_200_150, 3_931_920, 3_429_000),
            "http://schemas.openxmlformats.org/drawingml/2006/chart",
            &format!(
                r#"<c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="{id}"/>"#
            ),
        ));
    }
    deck.first_slide(6, &format!("{}{frames}", title("Native charts")), "");
    deck.finish()
}

/// Japanese title; Simplified Chinese and Korean runs with East Asian
/// typefaces; Arabic and Hebrew right-to-left paragraphs with complex-script
/// typefaces.
fn cjk_rtl() -> Vec<u8> {
    let mut deck = Deck::new();
    let title = placeholder(
        2,
        "Title 1",
        r#"<p:ph type="title"/>"#,
        &paragraph(
            "",
            &run(
                r#" lang="ja-JP" altLang="en-US""#,
                r#"<a:ea typeface="Yu Gothic"/>"#,
                "四半期の見通し",
            ),
        ),
    );
    let right_to_left = r#"<a:pPr algn="r" rtl="1"/>"#;
    let paragraphs = [
        paragraph(
            "",
            &run(
                r#" lang="zh-CN" altLang="en-US""#,
                r#"<a:ea typeface="Microsoft YaHei"/>"#,
                "季度收入增长了百分之十二。",
            ),
        ),
        paragraph(
            "",
            &run(
                r#" lang="ko-KR" altLang="en-US""#,
                r#"<a:ea typeface="Malgun Gothic"/>"#,
                "분기 매출이 증가했습니다.",
            ),
        ),
        paragraph(
            right_to_left,
            &run(
                r#" lang="ar-SA""#,
                r#"<a:cs typeface="Arial"/>"#,
                "ارتفعت الإيرادات الفصلية.",
            ),
        ),
        paragraph(
            right_to_left,
            &run(
                r#" lang="he-IL""#,
                r#"<a:cs typeface="Arial"/>"#,
                "ההכנסות הרבעוניות עלו.",
            ),
        ),
    ]
    .concat();
    let body = placeholder(
        3,
        "Content Placeholder 2",
        r#"<p:ph idx="1"/>"#,
        &paragraphs,
    );
    deck.first_slide(2, &format!("{title}{body}"), "");
    deck.finish()
}

const COMMENT_AUTHORS: &str = r#"<p:cmAuthor id="0" name="Ada Reviewer" initials="AR" lastIdx="1" clrIdx="0"/><p:cmAuthor id="1" name="Bo Editor" initials="BE" lastIdx="1" clrIdx="1"/>"#;

/// Two authors, a comment on slide 1 and a threaded reply to it, as
/// PowerPoint 2013 and later write legacy comments.
fn comments_legacy() -> Vec<u8> {
    let mut deck = Deck::new();
    deck.first_slide(
        2,
        &format!(
            "{}{}",
            title("Legacy comments"),
            placeholder(
                3,
                "Content Placeholder 2",
                r#"<p:ph idx="1"/>"#,
                &paragraph("", &plain("Reviewed text")),
            )
        ),
        "",
    );
    let p = r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
    deck.add(
        "ppt/commentAuthors.xml",
        "application/vnd.openxmlformats-officedocument.presentationml.commentAuthors+xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:cmAuthorLst {p}>{COMMENT_AUTHORS}</p:cmAuthorLst>"#
        ),
    );
    let reply = r#"<p:extLst><p:ext uri="{C676402C-5697-4E1C-873F-D02D1690AC5C}"><p15:threadingInfo xmlns:p15="http://schemas.microsoft.com/office/powerpoint/2012/main" timeZoneBias="0"><p15:parentCm authorId="0" idx="1"/></p15:threadingInfo></p:ext></p:extLst>"#;
    deck.add(
        "ppt/comments/comment1.xml",
        "application/vnd.openxmlformats-officedocument.presentationml.comments+xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:cmLst {p}><p:cm authorId="0" dt="2026-09-28T09:00:00.000" idx="1"><p:pos x="10" y="10"/><p:text>Check the quarter totals.</p:text></p:cm><p:cm authorId="1" dt="2026-09-28T10:30:00.000" idx="1"><p:pos x="10" y="10"/><p:text>Totals checked against the model.</p:text>{reply}</p:cm></p:cmLst>"#
        ),
    );
    deck.relate(
        PRESENTATION,
        "rIdAuthors",
        "commentAuthors",
        "commentAuthors.xml",
    );
    deck.relate(
        SLIDE1,
        "rIdComments",
        "comments",
        "../comments/comment1.xml",
    );
    deck.finish()
}

/// Two authors and two modern (PowerPoint 365) comments on slide 1: one on
/// the slide with a reply, one on the title by its id, resolved.
fn comments_modern() -> Vec<u8> {
    let mut deck = Deck::new();
    deck.first_slide(
        2,
        &format!(
            "{}{}",
            title("Modern comments"),
            placeholder(
                3,
                "Content Placeholder 2",
                r#"<p:ph idx="1"/>"#,
                &paragraph("", &plain("Reviewed text")),
            )
        ),
        "",
    );
    let namespaces = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p188="http://schemas.microsoft.com/office/powerpoint/2018/8/main""#;
    let ada = "{1B2C3D4E-0000-4000-8000-000000000001}";
    let bo = "{1B2C3D4E-0000-4000-8000-000000000002}";
    deck.add(
        "ppt/authors.xml",
        "application/vnd.ms-powerpoint.authors+xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p188:authorLst {namespaces}><p188:author id="{ada}" name="Ada Reviewer" initials="AR" userId="Ada Reviewer" providerId="None"/><p188:author id="{bo}" name="Bo Editor" initials="BE" userId="Bo Editor" providerId="None"/></p188:authorLst>"#
        ),
    );
    let text = |text: &str| {
        format!(
            r#"<p188:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US"/><a:t>{text}</a:t></a:r></a:p></p188:txBody>"#
        )
    };
    let slide_moniker = r#"<pc:sldMkLst xmlns:pc="http://schemas.microsoft.com/office/powerpoint/2013/main/command"><pc:docMk/><pc:sldMk cId="0" sldId="256"/></pc:sldMkLst>"#;
    let title_moniker = r#"<ac:deMkLst xmlns:ac="http://schemas.microsoft.com/office/drawing/2013/main/command" xmlns:pc="http://schemas.microsoft.com/office/powerpoint/2013/main/command"><pc:docMk/><pc:sldMk cId="0" sldId="256"/><ac:spMk id="2" creationId="{00000000-0000-0000-0000-000000000002}"/></ac:deMkLst>"#;
    deck.add(
        "ppt/comments/modernComment_100_1.xml",
        "application/vnd.ms-powerpoint.comments+xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p188:cmLst {namespaces}><p188:cm id="{{6A1D0000-0000-4000-8000-000000000001}}" authorId="{ada}" created="2026-09-28T09:00:00.000">{slide_moniker}<p188:pos x="10" y="10"/><p188:replyLst><p188:reply id="{{6A1D0000-0000-4000-8000-000000000002}}" authorId="{bo}" created="2026-09-28T10:30:00.000">{}</p188:reply></p188:replyLst>{}</p188:cm><p188:cm id="{{6A1D0000-0000-4000-8000-000000000003}}" authorId="{bo}" created="2026-09-28T11:00:00.000" status="resolved">{title_moniker}<p188:pos x="10" y="10"/>{}</p188:cm></p188:cmLst>"#,
            text("Totals checked against the model."),
            text("Check the quarter totals."),
            text("Shorten the title."),
        ),
    );
    deck.relate(
        PRESENTATION,
        "rIdAuthors",
        "http://schemas.microsoft.com/office/2018/10/relationships/authors",
        "authors.xml",
    );
    deck.relate(
        SLIDE1,
        "rIdComments",
        "http://schemas.microsoft.com/office/2018/10/relationships/comments",
        "../comments/modernComment_100_1.xml",
    );
    deck.finish()
}

/// An embedded-font list naming a regular face whose part is inert bytes,
/// not a font, and a title set in that typeface.
fn embedded_font() -> Vec<u8> {
    let mut deck = Deck::new();
    let title = placeholder(
        2,
        "Title 1",
        r#"<p:ph type="title"/>"#,
        &paragraph(
            "",
            &run(
                r#" lang="en-US""#,
                r#"<a:latin typeface="Glass Display"/>"#,
                "Embedded typeface",
            ),
        ),
    );
    deck.first_slide(6, &title, "");
    deck.add_default("fntdata", "application/x-fontdata");
    deck.put(
        "ppt/fonts/font1.fntdata",
        inert("embedded font (not a font)"),
    );
    deck.relate(PRESENTATION, "rIdFont1", "font", "fonts/font1.fntdata");
    deck.replace(
        PRESENTATION,
        r#"<p:notesSz cx="6858000" cy="9144000"/>"#,
        r#"<p:notesSz cx="6858000" cy="9144000"/><p:embeddedFontLst><p:embeddedFont><p:font typeface="Glass Display" pitchFamily="2" charset="0"/><p:regular r:id="rIdFont1"/></p:embeddedFont></p:embeddedFontLst>"#,
    );
    deck.replace(
        PRESENTATION,
        r#"saveSubsetFonts="1""#,
        r#"embedTrueTypeFonts="1" saveSubsetFonts="1""#,
    );
    deck.finish()
}

/// A group of two shapes, a connector joining a mirrored shape to a turned
/// one, and those two shapes.
fn groups_connectors() -> Vec<u8> {
    let mut deck = Deck::new();
    let group = format!(
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="3" name="Process Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm>{}<a:chOff x="0" y="0"/><a:chExt cx="3657600" cy="1371600"/></a:xfrm></p:grpSpPr>{}{}</p:grpSp>"#,
        bounds(457_200, 1_143_000, 3_657_600, 1_371_600),
        shape(
            4,
            "Step One",
            "rect",
            &xfrm(0, 0, 1_371_600, 1_371_600),
            "Plan"
        ),
        shape(
            5,
            "Step Two",
            "ellipse",
            &xfrm(2_286_000, 0, 1_371_600, 1_371_600),
            "Ship"
        ),
    );
    let mirrored = shape(
        6,
        "Mirrored Box",
        "roundRect",
        &format!(
            r#"<a:xfrm flipH="1">{}</a:xfrm>"#,
            bounds(5_029_200, 1_143_000, 1_371_600, 914_400)
        ),
        "Mirrored",
    );
    let turned = shape(
        7,
        "Turned Box",
        "rect",
        &format!(
            r#"<a:xfrm rot="2700000">{}</a:xfrm>"#,
            bounds(7_086_600, 3_200_400, 1_143_000, 914_400)
        ),
        "Turned",
    );
    let connector = format!(
        r#"<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="8" name="Straight Arrow Connector 7"/><p:cNvCxnSpPr><a:stCxn id="6" idx="2"/><a:endCxn id="7" idx="0"/></p:cNvCxnSpPr><p:nvPr/></p:nvCxnSpPr><p:spPr>{}<a:prstGeom prst="straightConnector1"><a:avLst/></a:prstGeom><a:ln w="19050"><a:solidFill><a:schemeClr val="accent1"/></a:solidFill><a:tailEnd type="triangle"/></a:ln></p:spPr></p:cxnSp>"#,
        xfrm(5_715_000, 2_057_400, 1_943_100, 1_143_000)
    );
    deck.first_slide(
        6,
        &format!(
            "{}{group}{mirrored}{turned}{connector}",
            title("Groups and connectors")
        ),
        "",
    );
    deck.finish()
}

/// Placeholders without transforms, so their boxes come from the layout;
/// a body that shrinks on overflow, with a scheme-coloured bullet, reduced
/// line spacing, a line break inside a paragraph, a second-level paragraph
/// with space before it, and text long enough to wrap.
fn inherited() -> Vec<u8> {
    let mut deck = Deck::new();
    let paragraphs = [
        paragraph(
            r#"<a:pPr><a:lnSpc><a:spcPct val="90000"/></a:lnSpc><a:buFont typeface="Arial"/><a:buChar char="&#8226;"/></a:pPr>"#,
            &run(
                r#" lang="en-US""#,
                r#"<a:solidFill><a:schemeClr val="accent2"/></a:solidFill>"#,
                "Scheme-coloured bullet",
            ),
        ),
        format!(
            r#"<a:p>{}<a:br><a:rPr lang="en-US"/></a:br>{}</a:p>"#,
            plain("First line"),
            plain("after a line break")
        ),
        paragraph(
            r#"<a:pPr lvl="1"><a:spcBef><a:spcPts val="1200"/></a:spcBef></a:pPr>"#,
            &plain("Second level, twelve points below the line above"),
        ),
        paragraph(
            "",
            &plain("A long paragraph wraps across the width of the body placeholder it inherits from the layout, so a reader that measures text must break it into several lines, and a reader that shrinks text on overflow must apply the font scale and line spacing reduction the body declares before it decides whether the text fits."),
        ),
    ]
    .concat();
    let body = format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="Content Placeholder 2"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr><a:normAutofit fontScale="85000" lnSpcReduction="10000"/></a:bodyPr><a:lstStyle/>{paragraphs}</p:txBody></p:sp>"#
    );
    deck.first_slide(2, &format!("{}{body}", title("Inherited formatting")), "");
    deck.finish()
}

/// Number of slides in `large-deck.pptx`.
pub const LARGE_DECK_SLIDES: usize = 300;

/// Three hundred title-only slides sharing one layout, each titled with its
/// number.
fn large_deck() -> Vec<u8> {
    let mut deck = Deck::new();
    deck.first_slide(6, &title("Slide 1"), "");
    for number in 2..=LARGE_DECK_SLIDES {
        deck.add_slide(6, &title(&format!("Slide {number}")));
    }
    deck.finish()
}

/// A macro-enabled presentation whose `vbaProject` relationship reaches a
/// VBA part that is inert bytes, not a VBA project.
fn macro_wired() -> Vec<u8> {
    let mut deck = Deck::new();
    deck.first_slide(6, &title("Macro wiring"), "");
    deck.replace(
        CONTENT_TYPES,
        PPTX_MAIN,
        "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml",
    );
    deck.add(
        "ppt/vbaProject.bin",
        "application/vnd.ms-office.vbaProject",
        inert("VBA project (not a VBA project)"),
    );
    deck.relate(
        PRESENTATION,
        "rIdVba",
        "http://schemas.microsoft.com/office/2006/relationships/vbaProject",
        "vbaProject.bin",
    );
    deck.finish()
}

/// A media picture: `kind` names its `a:videoFile` or `a:audioFile`, wired
/// as PowerPoint 2010 and later write it, with `p14:media` embedding the
/// same part and the 1x1 picture as its poster or icon.
fn media_picture(id: u32, name: &str, kind: &str, link: &str, embed: &str, x: i64) -> String {
    format!(
        r#"<p:pic><p:nvPicPr><p:cNvPr id="{id}" name="{name}"><a:hlinkClick r:id="" action="ppaction://media"/></p:cNvPr><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr><a:{kind} r:link="{link}"/><p:extLst><p:ext uri="{{DAA4B4D4-6D71-4841-9C94-3DE7FCFB9230}}"><p14:media xmlns:p14="{P14}" r:embed="{embed}"/></p:ext></p:extLst></p:nvPr></p:nvPicPr><p:blipFill><a:blip r:embed="rIdPoster"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr>{}<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#,
        xfrm(x, 1_371_600, 2_743_200, 1_828_800)
    )
}

/// A video and an audio clip whose media parts are inert bytes, each with a
/// 1x1 picture as its poster or icon.
fn media() -> Vec<u8> {
    let mut deck = Deck::new();
    deck.add_default("mp4", "video/mp4");
    deck.add_default("m4a", "audio/mp4");
    deck.add_default("png", "image/png");
    deck.put("ppt/media/media1.mp4", inert("video (not playable media)"));
    deck.put("ppt/media/media2.m4a", inert("audio (not playable media)"));
    deck.put("ppt/media/image1.png", PIXEL_PNG);
    let media = "http://schemas.microsoft.com/office/2007/relationships/media";
    deck.relate(SLIDE1, "rIdVideo", "video", "../media/media1.mp4");
    deck.relate(SLIDE1, "rIdVideoMedia", media, "../media/media1.mp4");
    deck.relate(SLIDE1, "rIdAudio", "audio", "../media/media2.m4a");
    deck.relate(SLIDE1, "rIdAudioMedia", media, "../media/media2.m4a");
    deck.relate(SLIDE1, "rIdPoster", "image", "../media/image1.png");
    deck.first_slide(
        6,
        &format!(
            "{}{}{}",
            title("Media"),
            media_picture(3, "Clip", "videoFile", "rIdVideo", "rIdVideoMedia", 457_200),
            media_picture(
                4,
                "Narration",
                "audioFile",
                "rIdAudio",
                "rIdAudioMedia",
                4_572_000
            ),
        ),
        "",
    );
    deck.finish()
}

/// A SmartArt diagram and an embedded OLE object on a blank slide with no
/// text of its own. The diagram's data, layout, style and colour parts are
/// minimal and it has no drawing part; the OLE payload is inert bytes.
fn ole_smartart() -> Vec<u8> {
    let mut deck = Deck::new();
    let dgm = r#"xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let node = |id: &str, text: &str| {
        format!(
            r#"<dgm:pt modelId="{id}"><dgm:prSet/><dgm:spPr/><dgm:t><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US"/><a:t>{text}</a:t></a:r></a:p></dgm:t></dgm:pt>"#
        )
    };
    let diagram_parts = [
        (
            "data",
            "diagramData",
            "Data",
            format!(
                r#"<dgm:dataModel {dgm}><dgm:ptLst><dgm:pt modelId="{{D0000000-0000-4000-8000-000000000000}}" type="doc"><dgm:prSet/><dgm:spPr/><dgm:t><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang="en-US"/></a:p></dgm:t></dgm:pt>{}{}</dgm:ptLst><dgm:cxnLst><dgm:cxn modelId="{{D0000000-0000-4000-8000-000000000003}}" srcId="{{D0000000-0000-4000-8000-000000000000}}" destId="{{D0000000-0000-4000-8000-000000000001}}" srcOrd="0" destOrd="0"/><dgm:cxn modelId="{{D0000000-0000-4000-8000-000000000004}}" srcId="{{D0000000-0000-4000-8000-000000000000}}" destId="{{D0000000-0000-4000-8000-000000000002}}" srcOrd="1" destOrd="0"/></dgm:cxnLst><dgm:bg/><dgm:whole/></dgm:dataModel>"#,
                node("{D0000000-0000-4000-8000-000000000001}", "Plan"),
                node("{D0000000-0000-4000-8000-000000000002}", "Ship"),
            ),
        ),
        (
            "layout",
            "diagramLayout",
            "Layout",
            format!(
                r#"<dgm:layoutDef {dgm} uniqueId="urn:microsoft.com/office/officeart/2005/8/layout/default"><dgm:layoutNode name="diagram"/></dgm:layoutDef>"#
            ),
        ),
        (
            "quickStyle",
            "diagramQuickStyle",
            "Style",
            format!(
                r#"<dgm:styleDef {dgm} uniqueId="urn:microsoft.com/office/officeart/2005/8/quickstyle/simple1"/>"#
            ),
        ),
        (
            "colors",
            "diagramColors",
            "Colors",
            format!(
                r#"<dgm:colorsDef {dgm} uniqueId="urn:microsoft.com/office/officeart/2005/8/colors/accent1_2"/>"#
            ),
        ),
    ];
    let mut relationship_ids = Vec::new();
    for (stem, relationship, content, xml) in diagram_parts {
        let part = format!("ppt/diagrams/{stem}1.xml");
        deck.add(
            &part,
            &format!(
                "application/vnd.openxmlformats-officedocument.drawingml.diagram{content}+xml"
            ),
            format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>{xml}"#),
        );
        let id = format!("rIdDiagram{stem}");
        deck.relate(
            SLIDE1,
            &id,
            relationship,
            &format!("../diagrams/{stem}1.xml"),
        );
        relationship_ids.push(id);
    }
    let diagram = graphic_frame(
        2,
        "Diagram 1",
        &bounds(457_200, 457_200, 4_114_800, 2_743_200),
        "http://schemas.openxmlformats.org/drawingml/2006/diagram",
        &format!(
            r#"<dgm:relIds xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram" r:dm="{}" r:lo="{}" r:qs="{}" r:cs="{}"/>"#,
            relationship_ids[0], relationship_ids[1], relationship_ids[2], relationship_ids[3]
        ),
    );
    deck.add(
        "ppt/embeddings/oleObject1.bin",
        "application/vnd.openxmlformats-officedocument.oleObject",
        inert("OLE object (not an OLE compound file)"),
    );
    deck.relate(
        SLIDE1,
        "rIdOle",
        "oleObject",
        "../embeddings/oleObject1.bin",
    );
    let ole = graphic_frame(
        3,
        "Object 2",
        &bounds(5_029_200, 457_200, 914_400, 914_400),
        "http://schemas.openxmlformats.org/presentationml/2006/ole",
        r#"<p:oleObj name="Packager Shell Object" r:id="rIdOle" imgW="914400" imgH="914400" progId="Package"><p:embed/></p:oleObj>"#,
    );
    deck.first_slide(7, &format!("{diagram}{ole}"), "");
    deck.finish()
}

/// Three slides in two named sections (`p14:sectionLst`).
fn sections() -> Vec<u8> {
    let mut deck = Deck::new();
    deck.first_slide(6, &title("Introduction"), "");
    deck.add_slide(6, &title("Detail one"));
    deck.add_slide(6, &title("Detail two"));
    deck.replace(
        PRESENTATION,
        "</p:presentation>",
        &format!(
            r#"<p:extLst><p:ext uri="{{521415D9-36F7-43E2-AB2F-B90AF26B5E84}}"><p14:sectionLst xmlns:p14="{P14}"><p14:section name="Intro" id="{{5EC70000-0000-4000-8000-000000000001}}"><p14:sldIdLst><p14:sldId id="256"/></p14:sldIdLst></p14:section><p14:section name="Detail" id="{{5EC70000-0000-4000-8000-000000000002}}"><p14:sldIdLst><p14:sldId id="257"/><p14:sldId id="258"/></p14:sldIdLst></p14:section></p14:sectionLst></p:ext></p:extLst></p:presentation>"#
        ),
    );
    deck.finish()
}

/// The template saved as a PowerPoint template: only the presentation's
/// content type differs from a deck.
fn template_potx() -> Vec<u8> {
    let mut deck = Deck::new();
    deck.first_slide(
        2,
        &format!(
            "{}{}",
            title("Template title"),
            placeholder(
                3,
                "Content Placeholder 2",
                r#"<p:ph idx="1"/>"#,
                &paragraph("", &plain("Template body")),
            )
        ),
        "",
    );
    deck.replace(
        CONTENT_TYPES,
        PPTX_MAIN,
        "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml",
    );
    deck.finish()
}
