//! What a slide shows beneath its own objects: its background, the nearest
//! `p:bg` of the slide, its layout and its master, and the layout and master
//! artwork, their objects other than placeholders.
//!
//! Each layout and master is read once per open and its artwork stored once
//! in the descriptor, whatever the slide count; slides name the parts they
//! show. A layout that overrides the colour map recolours its master's
//! background and artwork, so a master is read once more for each such
//! layout that shows it. Artwork is read-only: its anchors name the layout
//! or master part, which no operation edits. Nothing here fails an open:
//! artwork or a background that cannot be read, or is past a bound, is left
//! undrawn with a warning.
use super::colour::Palette;
use super::inherit::SlideStyles;
use super::limits::{MAX_GRADIENT_STOPS, MAX_SHAPES_PER_SLIDE};
use super::xml::{self, Element};
use super::{
    read_image, read_shape, relationships, xsd_true, Package, ReadBudget, ShapeSource, SlideShape,
    SlidesError, SlidesErrorKind,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A slide's background: the nearest `p:bg` of the slide, its layout and its
/// master, resolved. The preview draws white for `none` and `unsupported`,
/// and the slide's warnings say why an unsupported one is not drawn.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SlideBackgroundFill {
    pub kind: SlideBackgroundKind,
    /// The slide, layout or master part whose `p:bg` this is; `None` when
    /// none of them has one.
    pub part: Option<String>,
    /// `solid`: the colour, `#RRGGBB`.
    pub color: Option<String>,
    /// `linear_gradient`: the gradient.
    pub gradient: Option<SlideGradient>,
    /// `image`: the media part, stretched over the slide. Its preview is the
    /// descriptor's `background_images` entry for it, which `render` embeds.
    pub image_part: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideBackgroundKind {
    /// No `p:bg`, `noFill`, or a background reference to no fill.
    #[default]
    None,
    Solid,
    /// `gradFill` with `lin`, or neither `lin` nor `path`.
    LinearGradient,
    /// `blipFill` stretched over the slide.
    Image,
    /// A radial or shape gradient, a pattern, a tiled or unreadable
    /// picture, a colour the core does not resolve, or more than
    /// `MAX_GRADIENT_STOPS` stops.
    Unsupported,
}

/// A linear gradient (`gradFill` with `lin`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideGradient {
    /// Degrees clockwise from left-to-right (`lin` `ang`).
    pub angle: f64,
    /// The angle applies to the unit square and scales with the slide
    /// (`lin` `scaled`), rather than to the slide itself.
    pub scaled: bool,
    /// In ascending position.
    pub stops: Vec<SlideGradientStop>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideGradientStop {
    /// How far along the gradient, 0 to 1 (`pos` in thousandths of a
    /// percent, clamped).
    pub position: f64,
    pub color: String,
}

/// A background and the warnings resolving it raised.
type Resolved = (SlideBackgroundFill, Vec<String>);

/// Layout and master artwork and backgrounds for one open, each part read
/// the first time a slide uses it.
pub(super) struct Artwork {
    /// Every layout and master read, by its `Beneath::key`, with its
    /// drawable objects (maybe none).
    parts: BTreeMap<String, Vec<SlideShape>>,
    /// Each layout and master's own background, by its `Beneath::key`;
    /// `None` for a part without `p:bg`.
    backgrounds: BTreeMap<String, Option<Resolved>>,
    /// Background pictures, base64-encoded once per media part.
    images: BTreeMap<String, String>,
    /// Artwork objects kept so far, against `budget`.
    shapes: usize,
    /// The most artwork objects the deck keeps; past it, a part's artwork
    /// is left undrawn with a warning.
    budget: usize,
    warnings: Vec<String>,
}

/// A layout or master beneath a slide, and the key its artwork and
/// background are stored under (`Slide::artwork_parts`): its part, or, for a
/// master beneath a layout that overrides the colour map, which recolours
/// both, `<master part>#<layout part>`. No part name holds a `#`.
struct Beneath<'a> {
    key: String,
    part: &'a str,
    root: &'a Element,
    kind: &'static str,
}

/// The slide's master and layout, in that order, when it has them.
fn beneath<'a>(styles: &SlideStyles<'a>) -> [Option<Beneath<'a>>; 2] {
    let layout = styles.layout();
    let recoloured_by = layout.filter(|_| styles.layout_colour_map().is_some());
    [
        styles.master().map(|(part, root)| Beneath {
            key: match recoloured_by {
                Some((layout, _)) => format!("{part}#{layout}"),
                None => part.to_owned(),
            },
            part,
            root,
            kind: "slide master",
        }),
        layout.map(|(part, root)| Beneath {
            key: part.to_owned(),
            part,
            root,
            kind: "slide layout",
        }),
    ]
}

impl Artwork {
    /// Keeps at most `budget` artwork objects: `MAX_DECK_SHAPES` for an
    /// open.
    pub(super) fn new(budget: usize) -> Self {
        Self {
            parts: BTreeMap::new(),
            backgrounds: BTreeMap::new(),
            images: BTreeMap::new(),
            shapes: 0,
            budget,
            warnings: Vec::new(),
        }
    }

    /// The keys (`Beneath::key`) of the layout and master artwork that shows
    /// beneath a slide, bottom first. `showMasterSp="0"` on the slide hides
    /// both; on the layout, the master's.
    pub(super) fn slide_parts(
        &mut self,
        package: &Package,
        styles: &SlideStyles,
        slide: &Element,
        preview_budget: &mut ReadBudget,
    ) -> Vec<String> {
        let hidden = |root: &Element| {
            root.attr("showMasterSp")
                .is_some_and(|v| !xsd_true(Some(v)))
        };
        if hidden(slide) {
            return Vec::new();
        }
        let [master, layout] = beneath(styles);
        let master = master.filter(|_| !layout.as_ref().is_some_and(|at| hidden(at.root)));
        [master, layout]
            .into_iter()
            .flatten()
            .filter(|source| {
                if !self.parts.contains_key(&source.key) {
                    let shapes = self.read(package, styles, source, preview_budget);
                    self.parts.insert(source.key.clone(), shapes);
                }
                !self.parts[&source.key].is_empty()
            })
            .map(|source| source.key)
            .collect()
    }

    /// The drawable objects of one layout or master; none, with a warning,
    /// when they cannot be read or are past a bound.
    fn read(
        &mut self,
        package: &Package,
        styles: &SlideStyles,
        source: &Beneath,
        preview_budget: &mut ReadBudget,
    ) -> Vec<SlideShape> {
        let part = source.part;
        match read_artwork(package, styles, source, preview_budget) {
            Ok(shapes) if self.shapes + shapes.len() > self.budget => {
                self.warn(format!(
                    "The artwork of {part} is not drawn: the deck's layout and master artwork is past {} objects",
                    self.budget
                ));
                Vec::new()
            }
            Ok(shapes) => {
                self.shapes += shapes.len();
                shapes
            }
            Err(error) => {
                self.warn(format!(
                    "The artwork of {part} is not drawn: {}",
                    error.message
                ));
                Vec::new()
            }
        }
    }

    /// Once: a master read again for a recolouring layout fails again.
    fn warn(&mut self, warning: String) {
        if !self.warnings.contains(&warning) {
            self.warnings.push(warning);
        }
    }

    /// A slide's background: its own `p:bg`, else its layout's, else its
    /// master's, else none.
    pub(super) fn background(
        &mut self,
        package: &Package,
        styles: &SlideStyles,
        (part, root): (&str, &Element),
        preview_budget: &mut ReadBudget,
    ) -> Resolved {
        let palette = styles.palette(root);
        if let Some(own) = self.resolve(package, styles, (part, root), palette, preview_budget) {
            return own;
        }
        let [master, layout] = beneath(styles);
        for source in [layout, master].into_iter().flatten() {
            if !self.backgrounds.contains_key(&source.key) {
                let palette = styles.inherited_palette();
                let at = (source.part, source.root);
                let resolved = self.resolve(package, styles, at, palette, preview_budget);
                self.backgrounds.insert(source.key.clone(), resolved);
            }
            if let Some(resolved) = &self.backgrounds[&source.key] {
                return resolved.clone();
            }
        }
        Resolved::default()
    }

    /// `root`'s own background through `palette`, or `None` when it has no
    /// `p:bg`. Its warnings name a layout or master part, and say "this
    /// slide" for a slide's own, so a copy of the slide reads the same.
    fn resolve(
        &mut self,
        package: &Package,
        styles: &SlideStyles,
        (part, root): (&str, &Element),
        palette: Palette,
        preview_budget: &mut ReadBudget,
    ) -> Option<Resolved> {
        let background = root.child("cSld")?.child("bg")?;
        let mut warnings = Vec::new();
        let fill = match (background.child("bgPr"), background.child("bgRef")) {
            (Some(properties), _) => match first_fill(properties) {
                Some(fill) => self.fill(
                    fill,
                    palette,
                    Some((package, part)),
                    preview_budget,
                    &mut warnings,
                ),
                None => Ok(Fill::default()),
            },
            (None, Some(reference)) => style_fill(styles, reference).and_then(|fill| match fill {
                None => Ok(Fill::default()),
                Some(fill) => {
                    let colour = reference.children.first();
                    let palette = palette.with_placeholder(colour);
                    self.fill(fill, palette, None, preview_budget, &mut warnings)
                }
            }),
            (None, None) => Ok(Fill::default()),
        };
        let fill = fill.unwrap_or_else(|reason| {
            let name = if root.name == "sld" {
                "this slide"
            } else {
                part
            };
            warnings.push(format!(
                "The background of {name} is not drawn ({reason}); the preview shows white"
            ));
            Fill {
                kind: SlideBackgroundKind::Unsupported,
                ..Fill::default()
            }
        });
        Some((
            SlideBackgroundFill {
                kind: fill.kind,
                part: Some(part.to_owned()),
                color: fill.color,
                gradient: fill.gradient,
                image_part: fill.image_part,
            },
            warnings,
        ))
    }

    /// One fill element resolved. A picture fill needs the part it sits in;
    /// a theme style's has none and is not drawn.
    fn fill(
        &mut self,
        fill: &Element,
        palette: Palette,
        picture_part: Option<(&Package, &str)>,
        preview_budget: &mut ReadBudget,
        warnings: &mut Vec<String>,
    ) -> Result<Fill, String> {
        match fill.name.as_str() {
            "noFill" => Ok(Fill::default()),
            "solidFill" => Ok(Fill {
                kind: SlideBackgroundKind::Solid,
                color: Some(palette.fill_colour(fill)?),
                ..Fill::default()
            }),
            "gradFill" => Ok(Fill {
                kind: SlideBackgroundKind::LinearGradient,
                gradient: Some(gradient(fill, palette)?),
                ..Fill::default()
            }),
            "blipFill" => {
                let (package, part) = picture_part.ok_or("a theme picture fill is not drawn")?;
                self.picture(package, part, fill, preview_budget, warnings)
                    .map(|image_part| Fill {
                        kind: SlideBackgroundKind::Image,
                        image_part: Some(image_part),
                        ..Fill::default()
                    })
            }
            "pattFill" => Err("pattern fills are not drawn".into()),
            other => Err(format!("{other} is not drawn")),
        }
    }

    /// The media part a stretched picture fill shows, base64-encoded into
    /// `images` once per open under the deck's image budget.
    fn picture(
        &mut self,
        package: &Package,
        part: &str,
        fill: &Element,
        preview_budget: &mut ReadBudget,
        warnings: &mut Vec<String>,
    ) -> Result<String, String> {
        if fill.child("tile").is_some() {
            return Err("tiled pictures are not drawn".into());
        }
        let rels = relationships(package, part).map_err(|error| error.message)?;
        let media = fill
            .first("blip")
            .and_then(|blip| blip.attr("r:embed"))
            .and_then(|id| rels.get(id))
            .filter(|rel| !rel.external)
            .ok_or("its picture is linked or missing")?;
        let media = xml::resolve_part(part, &media.target).map_err(|error| error.message)?;
        if self.images.contains_key(&media) {
            return Ok(media);
        }
        let mut reasons = Vec::new();
        let image = read_image(package, part, fill, &rels, &mut reasons, preview_budget)
            .map_err(|error| error.message)?;
        match image {
            Some(image) => {
                // A crop is drawn uncropped; say so.
                warnings.extend(reasons);
                if let Some(data_url) = image.data_url {
                    self.images.insert(media.clone(), data_url);
                }
                Ok(media)
            }
            None => Err(reasons.join("; ")),
        }
    }

    /// What the descriptor keeps once every slide is read.
    pub(super) fn finish(self) -> Finished {
        Finished {
            artwork: self
                .parts
                .into_iter()
                .filter(|(_, shapes)| !shapes.is_empty())
                .collect(),
            background_images: self.images,
            warnings: self.warnings,
        }
    }
}

/// The artwork of each part that has any, the background pictures, and
/// the warnings about both.
pub(super) struct Finished {
    pub(super) artwork: BTreeMap<String, Vec<SlideShape>>,
    pub(super) background_images: BTreeMap<String, String>,
    pub(super) warnings: Vec<String>,
}

/// A resolved fill before it names its part.
#[derive(Default)]
struct Fill {
    kind: SlideBackgroundKind,
    color: Option<String>,
    gradient: Option<SlideGradient>,
    image_part: Option<String>,
}

/// The fills a shape, background or character properties may hold, one at
/// most.
pub(super) const FILLS: [&str; 6] = [
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
];

pub(super) fn first_fill(properties: &Element) -> Option<&Element> {
    properties
        .children
        .iter()
        .find(|child| FILLS.contains(&child.name.as_str()))
}

/// The theme fill a style reference (a background's `bgRef`, a shape
/// style's `fillRef`) names: `idx` 1 to 999 is a `fillStyleLst` entry, 1001
/// on a `bgFillStyleLst` one, and 0 or 1000 none.
pub(super) fn style_fill<'a>(
    styles: &SlideStyles<'a>,
    reference: &Element,
) -> Result<Option<&'a Element>, String> {
    let index = reference
        .attr("idx")
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or("its style reference has no index")?;
    let (fills, backgrounds) = styles.fill_styles();
    let (list, at) = match index.checked_sub(1001) {
        Some(at) => (backgrounds, at),
        None if index % 1000 == 0 => return Ok(None),
        None => (fills, index - 1),
    };
    list.and_then(|list| {
        list.children
            .iter()
            .filter(|child| FILLS.contains(&child.name.as_str()))
            .nth(at)
    })
    .map(Some)
    .ok_or_else(|| format!("its style reference {index} names no theme fill"))
}

/// A `gradFill` as a linear gradient; radial and shape gradients, and ones
/// with too many stops, refuse.
fn gradient(fill: &Element, palette: Palette) -> Result<SlideGradient, String> {
    if fill.child("path").is_some() {
        return Err("radial and shape gradients are not drawn".into());
    }
    let stops = fill
        .child("gsLst")
        .map(|list| &list.children[..])
        .unwrap_or_default();
    if stops.len() > MAX_GRADIENT_STOPS {
        return Err(format!(
            "the gradient has more than {MAX_GRADIENT_STOPS} stops"
        ));
    }
    let mut stops = stops
        .iter()
        .filter(|stop| stop.name == "gs")
        .map(|stop| {
            let position = stop
                .attr("pos")
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|value| value.is_finite())
                .ok_or("a gradient stop has no position")?;
            Ok(SlideGradientStop {
                position: (position / 100_000.0).clamp(0.0, 1.0),
                color: palette.fill_colour(stop)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if stops.is_empty() {
        return Err("the gradient has no stops".into());
    }
    stops.sort_by(|a, b| a.position.total_cmp(&b.position));
    let line = fill.child("lin");
    Ok(SlideGradient {
        angle: line
            .and_then(|line| line.attr("ang"))
            .and_then(|value| value.parse::<i64>().ok())
            .map_or(0.0, |angle| (angle as f64 / 60_000.0).rem_euclid(360.0)),
        scaled: line.is_some_and(|line| xsd_true(line.attr("scaled"))),
        stops,
    })
}

/// The drawable objects of a layout or master's shape tree: everything but
/// placeholders, which are prompts, and hidden objects. Their colours
/// resolve through the slide's inherited palette.
fn read_artwork(
    package: &Package,
    styles: &SlideStyles,
    &Beneath {
        part, root, kind, ..
    }: &Beneath,
    preview_budget: &mut ReadBudget,
) -> Result<Vec<SlideShape>, SlidesError> {
    let tree = root
        .child("cSld")
        .and_then(|data| data.child("spTree"))
        .ok_or_else(|| SlidesError::new(SlidesErrorKind::Malformed, "it has no shape tree"))?;
    let rels = relationships(package, part)?;
    let source = ShapeSource {
        package,
        part,
        rels: &rels,
        styles,
        palette: styles.inherited_palette(),
        artwork: Some(kind),
        member: false,
        chart: false,
    };
    let mut shapes = Vec::new();
    let mut seen = BTreeSet::new();
    for node in &tree.children {
        if matches!(node.name.as_str(), "nvGrpSpPr" | "grpSpPr" | "extLst")
            || node.first("ph").is_some()
            || node
                .first("cNvPr")
                .is_some_and(|identity| xsd_true(identity.attr("hidden")))
        {
            continue;
        }
        if shapes.len() >= MAX_SHAPES_PER_SLIDE {
            return Err(SlidesError::new(
                SlidesErrorKind::LimitExceeded,
                format!("it has more than {MAX_SHAPES_PER_SLIDE} objects"),
            ));
        }
        let shape = read_shape(&source, node, preview_budget)?;
        if !seen.insert(shape.anchor.shape_id.clone()) {
            return Err(SlidesError::new(
                SlidesErrorKind::Malformed,
                "two of its objects share an id",
            ));
        }
        shapes.push(shape);
    }
    Ok(shapes)
}
