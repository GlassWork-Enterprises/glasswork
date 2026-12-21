//! Placeholder inheritance. A run's size, weight, style, typeface and letter
//! spacing, and a paragraph's alignment, resolve through the chain PowerPoint
//! walks, nearest first: the run, its paragraph, the shape's list style, the
//! matching layout placeholder, the matching master placeholder, the master's
//! title, body or other text style, and the presentation's default text
//! style. A placeholder without its own transform takes the matching layout
//! placeholder's, else the matching master placeholder's, and its body
//! properties (`bodyPr`: insets, anchor, wrap, autofit) resolve through the
//! same two placeholders. Paragraph spacing and bullet properties resolve
//! like alignment. A run's colour resolves through the same chain, with the
//! shape style's font colour (`p:style/a:fontRef`) between the shape's own
//! list style and the layout placeholder, and linked text takes the theme's
//! hyperlink colour unless its link says it takes the run's: both as
//! LibreOffice reads them (PowerPoint is unverified).
use super::artwork;
use super::colour::{self, Palette};
use super::xml::{self, Element};
use super::{
    related_part, Package, SlideGeometrySource, SlideSpacing, SlideSpacingUnit,
    SlideTextColorSource, SlideTextSizeSource, SlidesError, SlidesErrorKind,
};
use std::collections::BTreeMap;

/// PowerPoint's size for text when nothing in the package sets one.
const APPLICATION_DEFAULT_FONT_SIZE: f64 = 18.0;

/// The inheritance sources of one open: the presentation's default text
/// style, plus each layout and master a slide uses, parsed once. Masters and
/// themes only supply typography, colours and artwork, so one that cannot be
/// read drops its level with a warning instead of failing the open.
pub(super) struct TextStyles {
    presentation: Option<Element>,
    layouts: BTreeMap<String, Layout>,
    /// `None` marks a master that could not be read; it is warned about once.
    masters: BTreeMap<String, Option<Master>>,
    warnings: Vec<String>,
}

struct Layout {
    root: Element,
    master: Option<String>,
}

struct Master {
    root: Element,
    /// The theme the master's colours and style references resolve through.
    theme: Option<Element>,
    /// The theme's `majorFont` and `minorFont` Latin typefaces, which
    /// `+mj-lt` and `+mn-lt` name.
    major_font: Option<String>,
    minor_font: Option<String>,
}

impl TextStyles {
    pub(super) fn new(presentation: &Element) -> Self {
        Self {
            presentation: presentation.first("defaultTextStyle").cloned(),
            layouts: BTreeMap::new(),
            masters: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }

    /// The sources for a slide bound to `layout_part`. The layout, its master
    /// and the master's theme are parsed the first time a slide uses them, so
    /// a large deck parses each once. An unreadable layout fails the open; an
    /// unreadable master or theme adds a warning instead.
    pub(super) fn slide(
        &mut self,
        package: &Package,
        layout_part: Option<&str>,
    ) -> Result<SlideStyles<'_>, SlidesError> {
        if let Some(part) = layout_part.filter(|part| !self.layouts.contains_key(*part)) {
            let root = parse_part(package, part)?;
            let master = match required_part(package, part, "/slideMaster") {
                Ok(master) => Some(master),
                Err(error) => {
                    self.warnings.push(format!(
                        "The slide master of {part} could not be read ({error}); its slides inherit no master text styles"
                    ));
                    None
                }
            };
            if let Some(master) = master.as_deref() {
                if !self.masters.contains_key(master) {
                    let loaded = self.load_master(package, master);
                    self.masters.insert(master.to_owned(), loaded);
                }
            }
            self.layouts
                .insert(part.to_owned(), Layout { root, master });
        }
        let layout = layout_part.and_then(|part| self.layouts.get_key_value(part));
        let master = layout
            .and_then(|(_, layout)| layout.master.as_deref())
            .and_then(|part| self.masters.get_key_value(part))
            .and_then(|(part, master)| Some((part.as_str(), master.as_ref()?)));
        Ok(SlideStyles {
            layout_part: layout.map(|(part, _)| part.as_str()),
            layout: layout.map(|(_, layout)| &layout.root),
            master_part: master.map(|(part, _)| part),
            master: master.map(|(_, master)| master),
            presentation: self.presentation.as_ref(),
        })
    }

    fn load_master(&mut self, package: &Package, part: &str) -> Option<Master> {
        let root = match parse_part(package, part) {
            Ok(root) => root,
            Err(error) => {
                self.warnings.push(format!(
                    "Slide master {part} could not be read ({error}); its slides inherit no master text styles"
                ));
                return None;
            }
        };
        let theme = required_part(package, part, "/theme")
            .and_then(|theme| parse_part(package, &theme))
            .map_err(|error| {
                self.warnings.push(format!(
                    "The theme of {part} could not be read ({error}); theme fonts show as 'theme major font' and 'theme minor font', and theme colours do not resolve"
                ))
            })
            .ok();
        let font = |slot: &str| {
            theme
                .as_ref()
                .and_then(|theme| theme.first(slot))
                .and_then(|font| font.child("latin"))
                .and_then(|latin| latin.attr("typeface"))
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        };
        Some(Master {
            major_font: font("majorFont"),
            minor_font: font("minorFont"),
            root,
            theme,
        })
    }

    /// One warning per master or theme that could not be read.
    pub(super) fn into_warnings(self) -> Vec<String> {
        self.warnings
    }
}

/// The part `from` relates to with `kind`; a missing relationship is an error.
fn required_part(package: &Package, from: &str, kind: &str) -> Result<String, SlidesError> {
    related_part(package, from, kind)?.ok_or_else(|| {
        SlidesError::new(
            SlidesErrorKind::Malformed,
            format!("no {} relationship", kind.trim_start_matches('/')),
        )
    })
}

fn parse_part(package: &Package, part: &str) -> Result<Element, SlidesError> {
    package
        .xml(part)
        .map_err(SlidesError::from)
        .and_then(xml::parse)
}

pub(super) struct SlideStyles<'a> {
    layout_part: Option<&'a str>,
    layout: Option<&'a Element>,
    master_part: Option<&'a str>,
    master: Option<&'a Master>,
    presentation: Option<&'a Element>,
}

impl<'a> SlideStyles<'a> {
    /// The slide's layout: its part and root.
    pub(super) fn layout(&self) -> Option<(&'a str, &'a Element)> {
        self.layout_part.zip(self.layout)
    }

    /// The layout's master, when it could be read: its part and root.
    pub(super) fn master(&self) -> Option<(&'a str, &'a Element)> {
        self.master_part
            .zip(self.master)
            .map(|(part, master)| (part, &master.root))
    }

    /// The palette the slide's own objects and background resolve through:
    /// the colour map of `slide` (its root) when it overrides one, else the
    /// inherited palette's.
    pub(super) fn palette(&self, slide: &'a Element) -> Palette<'a> {
        match colour::override_map(slide) {
            Some(map) => Palette::new(Some(map), self.theme()),
            None => self.inherited_palette(),
        }
    }

    /// The palette the layout's and master's backgrounds and artwork resolve
    /// through beneath this slide: the layout's colour map when it overrides
    /// one, else the master's `clrMap`. A slide's own override does not
    /// reach them, as in LibreOffice; PowerPoint is unverified.
    pub(super) fn inherited_palette(&self) -> Palette<'a> {
        let map = self
            .layout_colour_map()
            .or_else(|| self.master.and_then(|master| master.root.child("clrMap")));
        Palette::new(map, self.theme())
    }

    /// The layout's own colour map, which recolours the master's background
    /// and artwork beneath its slides; `None` when it keeps the master's.
    pub(super) fn layout_colour_map(&self) -> Option<&'a Element> {
        self.layout.and_then(colour::override_map)
    }

    fn theme(&self) -> Option<&'a Element> {
        self.master.and_then(|master| master.theme.as_ref())
    }

    /// The master theme's `fmtScheme` fill style lists: `fillStyleLst` and
    /// `bgFillStyleLst`, which a background reference indexes.
    pub(super) fn fill_styles(&self) -> (Option<&'a Element>, Option<&'a Element>) {
        let list = |name| self.theme().and_then(|theme| theme.first(name));
        (list("fillStyleLst"), list("bgFillStyleLst"))
    }

    /// The list styles one slide object inherits from.
    pub(super) fn shape(&self, node: &'a Element) -> ShapeStyles<'a> {
        let placeholder = node.first("ph");
        let layout = placeholder
            .zip(self.layout)
            .and_then(|(ph, layout)| layout_placeholder(layout, ph));
        // The layout's declaration wins: a slide may omit `type` on a
        // placeholder its layout types (a date field matched by idx).
        let kind = layout
            .and_then(|shape| shape.first("ph"))
            .or(placeholder)
            .map(placeholder_type)
            .map(master_kind);
        let master = self.master;
        ShapeStyles {
            body: body_properties(node),
            font_colour: node
                .child("style")
                .and_then(|style| style.child("fontRef"))
                .filter(|reference| !reference.children.is_empty()),
            layout_placeholder: layout,
            master_placeholder: kind
                .zip(master)
                .and_then(|(kind, master)| master_placeholder(&master.root, kind)),
            own: list_style(node),
            text_style: master
                .and_then(|master| master.root.first("txStyles"))
                .and_then(|styles| {
                    styles.child(match kind {
                        Some("title") => "titleStyle",
                        Some("body") => "bodyStyle",
                        _ => "otherStyle",
                    })
                }),
            presentation: self.presentation,
            master,
        }
    }
}

/// The schema default for a placeholder without `type` is `obj`.
fn placeholder_type(ph: &Element) -> &str {
    ph.attr("type").unwrap_or("obj")
}

fn same_kind(left: &str, right: &str) -> bool {
    let title = |kind| matches!(kind, "title" | "ctrTitle");
    left == right || (title(left) && title(right))
}

/// A master holds one placeholder per kind: title, body, dt, ftr, sldNum.
/// Every other placeholder type inherits from the body.
fn master_kind(kind: &str) -> &str {
    match kind {
        "title" | "ctrTitle" => "title",
        "dt" | "ftr" | "sldNum" => kind,
        _ => "body",
    }
}

/// The layout placeholder a slide placeholder inherits from: the layout
/// placeholder with the same `idx` when the slide names one, else the one of
/// the same type (title and ctrTitle are one kind). An idx with no match
/// falls back to the type only when the slide declares a type. A layout
/// placeholder without `idx` has the schema default 0. `None` means the
/// layout has no slot for it: the placeholder inherits from the master only.
pub(super) fn layout_placeholder<'a>(layout: &'a Element, ph: &Element) -> Option<&'a Element> {
    let placeholders = || {
        layout
            .descendants("sp")
            .filter_map(|shape| shape.first("ph").map(|other| (shape, other)))
    };
    if let Some(idx) = ph.attr("idx") {
        let by_index = placeholders().find(|(_, other)| other.attr("idx").unwrap_or("0") == idx);
        if by_index.is_some() || ph.attr("type").is_none() {
            return by_index.map(|(shape, _)| shape);
        }
    }
    let kind = placeholder_type(ph);
    placeholders()
        .find(|(_, other)| same_kind(placeholder_type(other), kind))
        .map(|(shape, _)| shape)
}

fn master_placeholder<'a>(master: &'a Element, kind: &str) -> Option<&'a Element> {
    master.descendants("sp").find(|shape| {
        shape
            .first("ph")
            .is_some_and(|ph| master_kind(placeholder_type(ph)) == kind)
    })
}

fn body_properties(shape: &Element) -> Option<&Element> {
    shape.child("txBody").and_then(|body| body.child("bodyPr"))
}

fn list_style(shape: &Element) -> Option<&Element> {
    shape
        .child("txBody")
        .and_then(|body| body.child("lstStyle"))
}

pub(super) struct ShapeStyles<'a> {
    /// The object's own `bodyPr`.
    body: Option<&'a Element>,
    /// The shape style's font reference when it names a colour.
    font_colour: Option<&'a Element>,
    /// The layout and master placeholder shapes this object inherits from.
    layout_placeholder: Option<&'a Element>,
    master_placeholder: Option<&'a Element>,
    own: Option<&'a Element>,
    text_style: Option<&'a Element>,
    presentation: Option<&'a Element>,
    master: Option<&'a Master>,
}

impl<'a> ShapeStyles<'a> {
    /// The transform a placeholder without its own inherits, and its level:
    /// the matching layout placeholder's, else the matching master
    /// placeholder's. A placeholder with no transform passes to the next
    /// level; objects that are not placeholders inherit none.
    pub(super) fn inherited_transform(&self) -> Option<(&'a Element, SlideGeometrySource)> {
        [
            (self.layout_placeholder, SlideGeometrySource::Layout),
            (self.master_placeholder, SlideGeometrySource::Master),
        ]
        .into_iter()
        .find_map(|(shape, source)| Some((shape?.first("xfrm")?, source)))
    }

    /// The nearest `bodyPr` attribute: the object's own, then the matching
    /// layout placeholder's, then the matching master placeholder's.
    pub(super) fn body_attr(&self, key: &str) -> Option<&'a str> {
        [
            self.body,
            self.layout_placeholder.and_then(body_properties),
            self.master_placeholder.and_then(body_properties),
        ]
        .into_iter()
        .flatten()
        .find_map(|properties| properties.attr(key))
    }

    /// The nearest `bodyPr` autofit choice (`noAutofit`, `normAutofit` or
    /// `spAutoFit`), resolved like `body_attr`.
    pub(super) fn autofit(&self) -> Option<&'a Element> {
        [
            self.body,
            self.layout_placeholder.and_then(body_properties),
            self.master_placeholder.and_then(body_properties),
        ]
        .into_iter()
        .flatten()
        .find_map(|properties| {
            properties.children.iter().find(|child| {
                matches!(
                    child.name.as_str(),
                    "noAutofit" | "normAutofit" | "spAutoFit"
                )
            })
        })
    }

    /// The paragraph-property levels a paragraph inherits from, nearest
    /// first: its own `pPr`, then `lvlNpPr` of each list style for its level.
    pub(super) fn paragraph(&self, paragraph: &'a Element) -> ParagraphStyle<'a> {
        let properties = paragraph.child("pPr");
        let level = properties
            .and_then(|node| node.attr("lvl"))
            .and_then(|value| value.parse::<u8>().ok())
            .unwrap_or(0);
        let name = format!("lvl{}pPr", u16::from(level) + 1);
        let mut levels: Vec<_> = properties
            .map(|node| (SlideTextSizeSource::Paragraph, node))
            .into_iter()
            .collect();
        for (source, list) in [
            (SlideTextSizeSource::Shape, self.own),
            (
                SlideTextSizeSource::Layout,
                self.layout_placeholder.and_then(list_style),
            ),
            (
                SlideTextSizeSource::Master,
                self.master_placeholder.and_then(list_style),
            ),
            (SlideTextSizeSource::Master, self.text_style),
            (SlideTextSizeSource::Presentation, self.presentation),
        ] {
            levels.extend(
                list.and_then(|list| list.child(&name))
                    .map(|node| (source, node)),
            );
        }
        ParagraphStyle {
            levels,
            master: self.master,
            font_colour: self.font_colour,
            level,
        }
    }
}

pub(super) struct ParagraphStyle<'a> {
    levels: Vec<(SlideTextSizeSource, &'a Element)>,
    master: Option<&'a Master>,
    font_colour: Option<&'a Element>,
    /// The paragraph's outline level (`lvl`), 0 for the first.
    level: u8,
}

impl<'a> ParagraphStyle<'a> {
    /// `algn`; the schema default is left.
    pub(super) fn alignment(&self) -> &'a str {
        self.attr_of_paragraph("algn").unwrap_or("l")
    }

    /// The nearest paragraph-level attribute, such as `marL` or `indent`.
    pub(super) fn attr_of_paragraph(&self, key: &str) -> Option<&'a str> {
        self.levels.iter().find_map(|(_, node)| node.attr(key))
    }

    pub(super) fn level(&self) -> u8 {
        self.level
    }

    /// The nearest level's child named in `names`, and that level.
    fn nearest(&self, names: &[&str]) -> Option<(SlideTextSizeSource, &'a Element)> {
        self.levels.iter().find_map(|(source, node)| {
            node.children
                .iter()
                .find(|child| names.contains(&child.name.as_str()))
                .map(|child| (*source, child))
        })
    }

    /// The mark preceding the paragraph: the nearest level that sets
    /// `buChar`, `buAutoNum` or `buBlip` gives one, `buNone` none; the
    /// schema default is none.
    pub(super) fn mark(&self) -> Option<&'a Element> {
        self.nearest(&["buNone", "buChar", "buAutoNum", "buBlip"])
            .map(|(_, node)| node)
            .filter(|node| node.name != "buNone")
    }

    /// The mark's typeface (`buFont`), theme fonts resolved, and whether
    /// the deck declares it a symbol font (`charset="2"`); `None` when the
    /// mark follows the text's (`buFontTx`, the default).
    pub(super) fn mark_typeface(&self) -> Option<(String, bool)> {
        let (_, font) = self.nearest(&["buFontTx", "buFont"])?;
        font.attr("typeface")
            .filter(|name| !name.is_empty())
            .map(|name| {
                (
                    self.resolve_theme_font(name),
                    font.attr("charset") == Some("2"),
                )
            })
    }

    /// The mark's size in points for text of `text_size`, and where it came
    /// from: `buSzPts`, or `buSzPct` of the text's size; `None` when it
    /// follows the text (`buSzTx`, the default) or the value is not a
    /// positive number.
    pub(super) fn mark_size(&self, text_size: f64) -> Option<(f64, SlideTextSizeSource)> {
        let (source, node) = self.nearest(&["buSzTx", "buSzPct", "buSzPts"])?;
        let value = node.attr("val");
        let points = match node.name.as_str() {
            "buSzPts" => value
                .and_then(|value| value.parse::<f64>().ok())
                .map(|hundredths| hundredths / 100.0),
            "buSzPct" => super::percent(value).map(|percent| text_size * percent / 100.0),
            _ => None,
        }?;
        Some((points, source)).filter(|(points, _)| points.is_finite() && *points > 0.0)
    }

    /// The mark's colour element (`buClr`); `None` when it follows the text
    /// (`buClrTx`, the default).
    pub(super) fn mark_color(&self) -> Option<&'a Element> {
        self.nearest(&["buClrTx", "buClr"])
            .map(|(_, node)| node)
            .filter(|node| node.name == "buClr")
    }

    /// The nearest `lnSpc`, `spcBef` or `spcAft` (`name`) that holds a
    /// `spcPct` or `spcPts` with a number that is not negative.
    pub(super) fn spacing(&self, name: &str) -> Option<SlideSpacing> {
        self.levels.iter().find_map(|(_, node)| {
            let value = node.child(name)?.children.first()?;
            let (value, unit) = match value.name.as_str() {
                "spcPct" => (
                    super::percent(value.attr("val"))?,
                    SlideSpacingUnit::Percent,
                ),
                "spcPts" => (
                    value.attr("val")?.parse::<f64>().ok()? / 100.0,
                    SlideSpacingUnit::Points,
                ),
                _ => return None,
            };
            (value.is_finite() && value >= 0.0).then_some(SlideSpacing { value, unit })
        })
    }

    /// The run's own `rPr`, then each level's `defRPr`, nearest first.
    fn run_levels(
        &self,
        run: Option<&'a Element>,
    ) -> impl Iterator<Item = (SlideTextSizeSource, &'a Element)> + '_ {
        run.map(|node| (SlideTextSizeSource::Run, node))
            .into_iter()
            .chain(self.levels.iter().filter_map(|(source, node)| {
                node.child("defRPr").map(|properties| (*source, properties))
            }))
    }

    /// The nearest value of a run attribute such as `b`, `i` or `spc`.
    pub(super) fn attr(&self, run: Option<&'a Element>, key: &str) -> Option<&'a str> {
        self.run_levels(run).find_map(|(_, node)| node.attr(key))
    }

    /// The nearest `sz`, in points, and where it came from. The first level
    /// that sets a size decides, even outside the editable range (OOXML
    /// allows up to 4000 pt): edits enforce their range, reads report what
    /// the deck says. A value that is not a positive number is malformed and
    /// reads as unset.
    pub(super) fn size(&self, run: Option<&'a Element>) -> (f64, SlideTextSizeSource) {
        self.run_levels(run)
            .find_map(|(source, node)| {
                node.attr("sz")
                    .and_then(|value| value.parse::<f64>().ok())
                    .map(|hundredths| hundredths / 100.0)
                    .filter(|points| points.is_finite() && *points > 0.0)
                    .map(|points| (points, source))
            })
            .unwrap_or((APPLICATION_DEFAULT_FONT_SIZE, SlideTextSizeSource::Default))
    }

    /// The run's colour as `#RRGGBB` and the level it came from, nearest
    /// first: a hyperlink's theme colour (`hlink`) unless the link carries
    /// the Office 2018 extension saying it takes the run's colour
    /// (`hlinkClr val="tx"`); then the run and its paragraph, the shape's
    /// list style, the shape style's font colour, and the layout, master
    /// and presentation levels. `Ok(None)` when no level sets one; the
    /// reason when the nearest colour is not a solid one this resolves.
    pub(super) fn color(
        &self,
        run: Option<&'a Element>,
        palette: &Palette,
    ) -> Result<Option<(String, SlideTextColorSource)>, String> {
        let link = run.and_then(|node| node.child("hlinkClick"));
        if link.is_some_and(|link| !takes_text_colour(link)) {
            return palette
                .theme_colour("hlink")
                .map(|colour| Some((colour, SlideTextColorSource::Hyperlink)));
        }
        let fill = |(source, node): (SlideTextSizeSource, &'a Element)| {
            artwork::first_fill(node).map(|fill| (color_source(source), fill))
        };
        let own = |(source, _): &(SlideTextSizeSource, &'a Element)| {
            matches!(
                source,
                SlideTextSizeSource::Run
                    | SlideTextSizeSource::Paragraph
                    | SlideTextSizeSource::Shape
            )
        };
        let nearest = self
            .run_levels(run)
            .take_while(own)
            .filter_map(fill)
            .chain(
                self.font_colour
                    .map(|reference| (SlideTextColorSource::Style, reference)),
            )
            .chain(self.run_levels(run).skip_while(own).filter_map(fill))
            .next();
        let Some((source, fill)) = nearest else {
            return Ok(None);
        };
        match fill.name.as_str() {
            "solidFill" | "fontRef" => palette
                .fill_colour(fill)
                .map(|colour| Some((colour, source))),
            "noFill" => Err("text without a fill is not drawn".into()),
            "gradFill" => Err("gradient text fills are not drawn".into()),
            "blipFill" => Err("picture text fills are not drawn".into()),
            "pattFill" => Err("pattern text fills are not drawn".into()),
            _ => Err("group text fills are not drawn".into()),
        }
    }

    /// The nearest Latin typeface, with the theme's `+mj-lt` and `+mn-lt`
    /// resolved to the faces the theme names. Text that names none uses the
    /// theme's minor face.
    pub(super) fn typeface(&self, run: Option<&'a Element>) -> String {
        let named = self.run_levels(run).find_map(|(_, node)| {
            node.child("latin")
                .and_then(|latin| latin.attr("typeface"))
                .filter(|name| !name.is_empty())
        });
        self.resolve_theme_font(named.unwrap_or("+mn-lt"))
    }

    /// `name`, or the face the theme names for `+mj-lt` and `+mn-lt`.
    fn resolve_theme_font(&self, name: &str) -> String {
        let theme = |face: fn(&Master) -> Option<&String>, fallback: &str| {
            self.master
                .and_then(face)
                .cloned()
                .unwrap_or_else(|| fallback.into())
        };
        match name {
            "+mj-lt" => theme(|master| master.major_font.as_ref(), THEME_MAJOR_FONT),
            "+mn-lt" => theme(|master| master.minor_font.as_ref(), THEME_MINOR_FONT),
            name => name.into(),
        }
    }
}

/// A size level as the colour level it also is.
fn color_source(level: SlideTextSizeSource) -> SlideTextColorSource {
    match level {
        SlideTextSizeSource::Run => SlideTextColorSource::Run,
        SlideTextSizeSource::Paragraph => SlideTextColorSource::Paragraph,
        SlideTextSizeSource::Shape => SlideTextColorSource::Shape,
        SlideTextSizeSource::Layout => SlideTextColorSource::Layout,
        SlideTextSizeSource::Master => SlideTextColorSource::Master,
        SlideTextSizeSource::Presentation => SlideTextColorSource::Presentation,
        // No level is the default; `run_levels` never yields it.
        SlideTextSizeSource::Default => SlideTextColorSource::Unresolved,
    }
}

/// Whether a hyperlink's text takes its run's colour: the Office 2018
/// hyperlink-colour extension (`[MS-ODRAWXML]` `hlinkClr`) with `val="tx"`.
/// Without it, linked text shows the theme's hyperlink colour.
fn takes_text_colour(link: &Element) -> bool {
    link.child("extLst").is_some_and(|list| {
        list.children
            .iter()
            .filter(|node| node.name == "ext" && node.attr("uri") == Some(HYPERLINK_COLOR_EXT))
            .flat_map(|ext| &ext.children)
            .any(|node| node.name == "hlinkClr" && node.attr("val") == Some("tx"))
    })
}

/// The URI of the Office 2018 hyperlink-colour extension.
pub(super) const HYPERLINK_COLOR_EXT: &str = "{A12FA001-AC4F-418D-AE19-62706E023703}";

/// What `typeface` names when the theme a run's `+mj-lt` or `+mn-lt`
/// refers to names no face.
const THEME_MAJOR_FONT: &str = "theme major font";
const THEME_MINOR_FONT: &str = "theme minor font";

/// Whether `typeface` (a run's `source_family`) is a theme reference the
/// reader could not resolve to a face: one the theme leaves unnamed, or a
/// script's (`+mn-ea`) rather than the Latin one.
pub(super) fn unresolved_typeface(typeface: &str) -> bool {
    typeface.starts_with('+') || typeface == THEME_MAJOR_FONT || typeface == THEME_MINOR_FONT
}
