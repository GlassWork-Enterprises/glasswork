//! Deterministic fixed-stage SVG and measured text layout. Bundled fonts,
//! embedded images, escaped text; no external resources or executable markup.
use super::fonts::{self, SlideFaceMetrics};
use super::layout::{self, LineSpan, TextLayout};
use super::limits::{MAX_MARK_CHARS, MAX_RENDER_HEIGHT, MAX_RENDER_WIDTH, MIN_RENDER_WIDTH};
use super::preview_images::PreviewImages;
use super::{
    xml, Slide, SlideBackgroundKind, SlideGradient, SlideRect, SlideShape, SlideTable,
    SlideTableBorderKind, SlideTextAutofit, SlidesDocument, SlidesError, SlidesErrorKind,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlideRender {
    pub svg: String,
    pub text_fit: Vec<SlideTextFit>,
    pub warnings: Vec<String>,
    /// The bundled faces the SVG's text draws with, by `slide_face_css`
    /// name, in the order its style embeds them. With
    /// `SlideFaceEmbedding::Referenced`, the faces its empty style needs.
    pub faces: Vec<String>,
}

/// How a rendered SVG carries the bundled faces its text draws with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlideFaceEmbedding {
    /// Each face as an inline `@font-face` rule, so the SVG stands alone,
    /// as one shown through `<img>` must: an `<img>` reaches no other
    /// fonts. Each render then repeats every face it uses, about 0.08–1.1 MB
    /// apiece.
    Inline,
    /// The SVG's style is left empty, as `SLIDE_FACE_SLOT`. Replacing that
    /// slot with a `<style>` holding `slide_face_css` of each
    /// `SlideRender::faces` name, in order, gives the `Inline` SVG byte for
    /// byte, so a caller can fetch each face once and keep it.
    Referenced,
}

/// The empty style a `SlideFaceEmbedding::Referenced` SVG holds, once, in
/// place of its faces.
pub const SLIDE_FACE_SLOT: &str = "<style></style>";

/// How one text shape's laid-out text sits in its box. Everything here is
/// the preview's layout in the named faces, not PowerPoint's.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideTextFit {
    pub shape_id: String,
    pub status: SlideTextFitStatus,
    /// The widest laid-out line, in points, without insets or margins.
    pub measured_width: f64,
    /// The laid-out lines' total height, in points.
    pub measured_height: f64,
    /// Laid-out lines, empty ones included.
    pub lines: u32,
    /// Each laid-out line's drawn width in points, by line number: the
    /// advance of its text, without trailing spaces or the last
    /// character's letter spacing, with a justified line's added word
    /// spacing. The SVG draws line `n` of the slide's `i`th object as the
    /// `<text>` `shape-{i}-line-{n}`; a line with no text draws nothing
    /// and is 0. `measured_width` is the widest.
    pub line_widths: Vec<f64>,
    /// The faces the text was measured and drawn with, and the deck
    /// typeface each stands in for.
    pub measuring_faces: Vec<SlideMeasuringFace>,
}

/// One bundled face a text shape was measured with.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideMeasuringFace {
    /// The bundled family, such as `Carlito` or `Inter`.
    pub face: String,
    /// The deck's typeface the runs name.
    pub source_family: String,
    pub metrics: SlideFaceMetrics,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideTextFitStatus {
    /// Every line fits the box's inner width and the lines fit its inner
    /// height.
    FitsPreview,
    /// Fits as `fits_preview` does, at the smaller size or spacing that
    /// `normAutofit` stores (`font_scale`, `line_spacing_reduction`).
    ShrunkByAutofit,
    /// A line is wider than its room (no wrapping, or one character wider
    /// than the box) or the lines are taller than the inner height, at the
    /// stored autofit scale: the preview never recomputes it.
    Overflow,
    /// A preview face has no glyph for some of the text, so its extent is
    /// unknown; never reported as a fit.
    UnmeasuredGlyphs,
    /// Laid out but not measured: vertical or multi-column text, previewed
    /// horizontally in one column, or a paragraph whose mark the preview
    /// cannot place: one it does not draw (a picture bullet, a numbering
    /// scheme it does not write, a symbol-font character it has no
    /// equivalent for, or a mark over `MAX_MARK_CHARS` characters), whose
    /// width is unknown, or a mark that would start left of the box.
    UnsupportedLayout,
}

impl SlidesDocument {
    pub fn render_png(&self, slide_index: usize, width: u32) -> Result<Vec<u8>, SlidesError> {
        let width = width.clamp(MIN_RENDER_WIDTH, MAX_RENDER_WIDTH);
        let height = (width as f64 * self.descriptor.height / self.descriptor.width).ceil() as u32;
        if height > MAX_RENDER_HEIGHT {
            return Err(SlidesError::new(
                SlidesErrorKind::LimitExceeded,
                format!("Slide raster exceeds the {MAX_RENDER_HEIGHT}px height limit"),
            ));
        }
        let rendered = self.render(slide_index)?;
        let options = resvg::usvg::Options {
            font_family: fonts::SUBSTITUTE_FAMILY.into(),
            fontdb: fonts::database(),
            ..Default::default()
        };
        let tree = resvg::usvg::Tree::from_str(&rendered.svg, &options).map_err(|error| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                format!("Slide raster failed: {error}"),
            )
        })?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::LimitExceeded,
                "Could not allocate slide raster",
            )
        })?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(
                width as f32 / tree.size().width(),
                height as f32 / tree.size().height(),
            ),
            &mut pixmap.as_mut(),
        );
        pixmap.encode_png().map_err(|error| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                format!("Could not encode slide raster: {error}"),
            )
        })
    }

    /// The slide's SVG: its background, then its master and layout
    /// artwork, then its own objects, with each text shape's measured fit.
    /// The SVG embeds the faces it draws with.
    pub fn render(&self, slide_index: usize) -> Result<SlideRender, SlidesError> {
        self.render_with(slide_index, SlideFaceEmbedding::Inline)
    }

    /// `render`, with the SVG carrying its faces as `embedding` says.
    pub fn render_with(
        &self,
        slide_index: usize,
        embedding: SlideFaceEmbedding,
    ) -> Result<SlideRender, SlidesError> {
        let slide = self.descriptor.slides.get(slide_index).ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::StaleAnchor,
                "Slide index is outside the deck",
            )
        })?;
        let mut images = PreviewImages::new(&self.source);
        let mut warnings = slide.warnings.clone();
        let background = self.background_svg(slide, &mut images, &mut warnings);
        let mut canvas = Canvas {
            svg: String::new(),
            faces: BTreeSet::new(),
            warnings,
            images,
        };
        // Artwork is read-only: it reports no fit, and a retained object in
        // it is left undrawn (its warning says so) rather than boxed.
        let artwork = slide
            .artwork_parts
            .iter()
            .flat_map(|part| self.descriptor.artwork.get(part).into_iter().flatten());
        for (index, shape) in artwork.enumerate() {
            canvas.warnings.extend(shape.warnings.clone());
            if shape.opaque_kind.is_none() {
                canvas.draw(shape, "artwork", index, true);
            }
        }
        let mut text_fit = Vec::new();
        for (index, shape) in slide.shapes.iter().enumerate() {
            canvas.warnings.extend(shape.warnings.clone());
            let Some(layout) = canvas.draw(shape, "shape", index, false) else {
                continue;
            };
            if layout.unplaced_mark {
                canvas.warnings.push(format!(
                    "{} has a mark the preview cannot draw (a picture bullet, an unsupported numbering scheme, a symbol-font character without an equivalent, or over {MAX_MARK_CHARS} characters) or a mark left of its box; its fit is not measured",
                    shape.name
                ));
            }
            if let Some(warning) = autofit_warning(shape, layout.status) {
                canvas.warnings.push(warning);
            }
            if layout.broke_overlong_word {
                canvas.warnings.push(format!(
                    "{} has a word wider than its box; the preview breaks it between characters",
                    shape.name
                ));
            }
            text_fit.push(SlideTextFit {
                shape_id: shape.anchor.shape_id.clone(),
                status: layout.status,
                measured_width: layout.width,
                measured_height: layout.height,
                lines: u32::try_from(layout.lines.len()).unwrap_or(u32::MAX),
                line_widths: layout.lines.iter().map(|line| line.width).collect(),
                measuring_faces: layout.faces,
            });
        }
        // An SVG shown through <img> cannot reach the app's font faces, so
        // it embeds the faces it draws with, and only those, unless the
        // caller supplies them.
        let faces: Vec<_> = canvas.faces.into_iter().map(fonts::by_index).collect();
        let style: String = match embedding {
            SlideFaceEmbedding::Inline => faces.iter().map(|face| face.css()).collect(),
            SlideFaceEmbedding::Referenced => String::new(),
        };
        Ok(SlideRender {
            svg: format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">{background}<style>{style}</style>{}</svg>", self.descriptor.width, self.descriptor.height, self.descriptor.width, self.descriptor.height, canvas.svg),
            text_fit,
            warnings: canvas.warnings,
            faces: faces.iter().map(|face| face.key().to_owned()).collect(),
        })
    }

    /// The slide's background over the whole stage: white unless it is a
    /// solid colour, a linear gradient, or a picture the preview has.
    fn background_svg(
        &self,
        slide: &Slide,
        images: &mut PreviewImages<'_>,
        warnings: &mut Vec<String>,
    ) -> String {
        let (width, height) = (self.descriptor.width, self.descriptor.height);
        let fill = &slide.background_fill;
        let image = fill.image_part.as_ref().and_then(|part| {
            match images.load(
                part,
                self.descriptor
                    .background_images
                    .get(part)
                    .map(String::as_str),
            ) {
                Ok(image) => Some(image),
                Err(reason) => {
                    warnings.push(reason);
                    None
                }
            }
        });
        match (fill.kind, &fill.gradient, image) {
            (SlideBackgroundKind::LinearGradient, Some(gradient), _) => {
                let stops: String = gradient
                    .stops
                    .iter()
                    .map(|stop| {
                        format!(
                            "<stop offset=\"{}\" stop-color=\"{}\"/>",
                            stop.position,
                            xml::escape(&stop.color)
                        )
                    })
                    .collect();
                format!(
                    "<defs><linearGradient id=\"slide-background\" {}>{stops}</linearGradient></defs><rect width=\"100%\" height=\"100%\" fill=\"url(#slide-background)\"/>",
                    gradient_line(gradient, width, height)
                )
            }
            (SlideBackgroundKind::Image, _, Some(image)) => format!(
                "<rect width=\"100%\" height=\"100%\" fill=\"#ffffff\"/><image width=\"{width}\" height=\"{height}\" xlink:href=\"{}\" preserveAspectRatio=\"none\"/>",
                xml::escape(&image)
            ),
            _ => format!(
                "<rect width=\"100%\" height=\"100%\" fill=\"{}\"/>",
                xml::escape(&slide.background)
            ),
        }
    }
}

/// The gradient line's end points across a `width` by `height` stage. A
/// line at `angle` runs through the centre, just long enough that its end
/// isochromes touch the far corners: in the unit square when the angle
/// scales with the stage (`objectBoundingBox`), else in points.
fn gradient_line(gradient: &SlideGradient, width: f64, height: f64) -> String {
    let (sin, cos) = gradient.angle.to_radians().sin_cos();
    let (units, width, height) = if gradient.scaled {
        ("objectBoundingBox", 1.0, 1.0)
    } else {
        ("userSpaceOnUse", width, height)
    };
    let half = (width * cos.abs() + height * sin.abs()) / 2.0;
    let (x, y) = (width / 2.0, height / 2.0);
    // Rounded so an axis-aligned line reads as exact, not 359.99999999999994.
    // Adding 0 turns -0 into 0.
    let at = |value: f64| (value * 10_000.0).round() / 10_000.0 + 0.0;
    format!(
        "gradientUnits=\"{units}\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"",
        at(x - half * cos),
        at(y - half * sin),
        at(x + half * cos),
        at(y + half * sin)
    )
}

/// The SVG body being drawn, the faces it uses, and the warnings so far.
struct Canvas<'a> {
    svg: String,
    faces: BTreeSet<usize>,
    warnings: Vec<String>,
    images: PreviewImages<'a>,
}

impl Canvas<'_> {
    /// One object at its box: a picture, a table, a retained placeholder
    /// box, a chart member's custom outline, or a filled rectangle, rounded
    /// rectangle or ellipse, then its laid-out text, which is returned; or
    /// a group's or chart's members, each drawn so, whose text is not
    /// returned. Element ids start with `id` (`shape`
    /// or `artwork`) and the object's index. In `artwork`, retained members
    /// are left undrawn, as retained artwork is.
    fn draw<'a>(
        &mut self,
        shape: &'a SlideShape,
        id: &str,
        index: usize,
        artwork: bool,
    ) -> Option<TextLayout<'a>> {
        if shape.kind == "group" || shape.kind == "chart" {
            // Members are placed on the slide already: the group adds no
            // transform of its own.
            let prefix = format!("{id}-{index}");
            self.svg.push_str(&format!("<g id=\"{prefix}-group\">"));
            for (number, member) in shape.members.iter().enumerate() {
                if !(artwork && member.opaque_kind.is_some()) {
                    self.draw(member, &format!("{prefix}-member"), number, artwork);
                }
            }
            self.svg.push_str("</g>");
            return None;
        }
        let rect = shape.rect?;
        self.svg.push_str(&format!(
            "<g transform=\"translate({} {}) rotate({} {} {})\">",
            rect.x,
            rect.y,
            rect.rotation,
            rect.width / 2.0,
            rect.height / 2.0
        ));
        let image = shape
            .media_part
            .as_deref()
            .filter(|_| {
                shape.kind == "image"
                    || shape.image_data_url.is_some()
                    || matches!(
                        shape.opaque_kind,
                        Some(super::SlidesOpaqueKind::Video | super::SlidesOpaqueKind::Audio)
                    )
            })
            .and_then(
                |part| match self.images.load(part, shape.image_data_url.as_deref()) {
                    Ok(image) => Some(image),
                    Err(reason) => {
                        self.warnings.push(format!("{}: {reason}", shape.name));
                        None
                    }
                },
            );
        let svg = &mut self.svg;
        if let Some(image) = &image {
            svg.push_str(&format!("<image width=\"{}\" height=\"{}\" xlink:href=\"{}\" preserveAspectRatio=\"none\"/>", rect.width, rect.height, xml::escape(image)));
        } else if let Some(table) = &shape.table {
            self.table(shape, table, &format!("{id}-{index}"));
        } else if let Some(opaque) = shape
            .opaque_kind
            .or_else(|| (shape.kind == "image").then_some(super::SlidesOpaqueKind::Image))
        {
            let label = opaque.label("Object");
            let face = fonts::face(fonts::SUBSTITUTE_FAMILY, false, false);
            self.faces.insert(face.index());
            svg.push_str(&format!("<rect width=\"{}\" height=\"{}\" fill=\"#f3f4f6\" stroke=\"#9ca3af\" stroke-dasharray=\"4 3\"/><svg width=\"{}\" height=\"{}\" overflow=\"hidden\"><text x=\"6\" y=\"16\" font-family=\"{}\" font-size=\"10\" fill=\"#475569\">{} ({}, retained)</text></svg>", rect.width, rect.height, rect.width, rect.height, face.family, xml::escape(&shape.name), xml::escape(label)));
        } else if let Some(path) = &shape.path {
            svg.push_str(&path.svg(rect.width, rect.height, shape.fill.as_deref()));
        } else if let Some(fill) = &shape.fill {
            if shape.geometry == "ellipse" {
                svg.push_str(&format!(
                    "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" fill=\"{}\"/>",
                    rect.width / 2.0,
                    rect.height / 2.0,
                    rect.width / 2.0,
                    rect.height / 2.0,
                    fill
                ));
            } else {
                svg.push_str(&format!(
                    "<rect width=\"{}\" height=\"{}\" rx=\"{}\" fill=\"{}\"/>",
                    rect.width,
                    rect.height,
                    if shape.geometry == "roundRect" { 8 } else { 0 },
                    fill
                ));
            }
        }
        // Each laid-out line is one <text> at its computed position; no
        // clipping, so a measured overflow stays visible and reported.
        let layout = layout::layout_text(shape, &rect);
        if let Some(layout) = &layout {
            let group = match id {
                "shape" => format!("shape-text-{index}"),
                _ => format!("{id}-text-{index}"),
            };
            self.text(layout, &group, &format!("{id}-{index}"));
        }
        self.svg.push_str("</g>");
        layout
    }

    /// Laid-out lines as one `<g id="{group}">`, each mark and line a
    /// `<text>` whose id starts with `prefix`.
    fn text(&mut self, layout: &TextLayout, group: &str, prefix: &str) {
        if layout.status == SlideTextFitStatus::UnmeasuredGlyphs {
            self.warnings.push(format!(
                "{group} contains glyphs missing from the bundled preview fonts; some characters may appear as boxes and text fit is unknown"
            ));
        }
        for face in &layout.faces {
            if face.metrics == SlideFaceMetrics::InterSubstitute {
                let warning = format!(
                    "Preview substitutes {} for {}; glyph widths and layout may differ",
                    face.face, face.source_family
                );
                if !self.warnings.contains(&warning) {
                    self.warnings.push(warning);
                }
            }
        }
        let svg = &mut self.svg;
        svg.push_str(&format!("<g id=\"{group}\">"));
        for (number, line) in layout.lines.iter().enumerate() {
            if let Some(mark) = line.mark.as_ref().filter(|mark| !mark.span.text.is_empty()) {
                self.faces.insert(mark.span.face.index());
                svg.push_str(&format!(
                    "<text id=\"{prefix}-mark-{number}\" x=\"{}\" y=\"{}\" xml:space=\"preserve\">{}</text>",
                    mark.x,
                    line.baseline,
                    span_svg(&mark.span)
                ));
            }
            if line.spans.is_empty() {
                continue;
            }
            svg.push_str(&format!(
                "<text id=\"{prefix}-line-{number}\" x=\"{}\" y=\"{}\" xml:space=\"preserve\"",
                line.x, line.baseline
            ));
            if line.word_spacing != 0.0 {
                svg.push_str(&format!(" word-spacing=\"{}\"", line.word_spacing));
            }
            svg.push('>');
            for span in &line.spans {
                self.faces.insert(span.face.index());
                svg.push_str(&span_svg(span));
            }
            svg.push_str("</text>");
        }
        svg.push_str("</g>");
    }

    /// A table from the frame's top-left corner: each cell that is not
    /// merged away, over the columns and rows it spans, as its own fill,
    /// then every unset or unsupported edge as a thin grey line, then the
    /// solid edges, then each cell's text. Ids start with `prefix`. Rows
    /// keep their stored heights; a cell whose text overflows its box, or
    /// an empty cell too short for its empty line, adds a warning.
    fn table(&mut self, shape: &SlideShape, table: &SlideTable, prefix: &str) {
        let columns = offsets(table.columns.iter().copied());
        let rows = offsets(table.rows.iter().map(|row| row.height));
        // Each drawn cell with its box, from the table's top-left corner.
        let cells: Vec<_> = table
            .rows
            .iter()
            .enumerate()
            .flat_map(|(row, cells)| {
                cells
                    .cells
                    .iter()
                    .enumerate()
                    .map(move |(column, cell)| (row, column, cell))
            })
            .filter(|(_, _, cell)| !cell.merged)
            .map(|(row, column, cell)| {
                // Spans end inside the grid: the reader refuses any other.
                let right = column + cell.grid_span as usize;
                let bottom = row + cell.row_span as usize;
                let rect = SlideRect {
                    x: columns[column],
                    y: rows[row],
                    width: columns[right] - columns[column],
                    height: rows[bottom] - rows[row],
                    rotation: 0.0,
                };
                (row, column, cell, rect)
            })
            .collect();
        self.svg.push_str(&format!("<g id=\"{prefix}-table\">"));
        for (_, _, cell, rect) in &cells {
            if let Some(fill) = &cell.fill {
                self.svg.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\"/>",
                    rect.x, rect.y, rect.width, rect.height, fill
                ));
            }
        }
        // Neighbouring cells share an edge; each line is drawn once.
        let mut drawn = BTreeSet::new();
        for solid in [false, true] {
            for (_, _, cell, rect) in &cells {
                let (left, top) = (rect.x, rect.y);
                let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
                let edges = &cell.borders;
                for (edge, [x1, y1, x2, y2]) in [
                    (&edges.left, [left, top, left, bottom]),
                    (&edges.right, [right, top, right, bottom]),
                    (&edges.top, [left, top, right, top]),
                    (&edges.bottom, [left, bottom, right, bottom]),
                ] {
                    let stroke = match (edge.kind, &edge.color) {
                        (SlideTableBorderKind::Solid, Some(color)) if solid => {
                            Some((color.as_str(), edge.width))
                        }
                        (SlideTableBorderKind::Unset | SlideTableBorderKind::Unsupported, _)
                            if !solid =>
                        {
                            Some(("#9ca3af", 0.75))
                        }
                        _ => None,
                    };
                    if let Some((color, width)) = stroke {
                        let line = format!(
                            "<line x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\" stroke=\"{}\" stroke-width=\"{width}\"/>",
                            xml::escape(color)
                        );
                        if drawn.insert(line.clone()) {
                            self.svg.push_str(&line);
                        }
                    }
                }
            }
        }
        let (mut overflowing, mut short) = (0, 0);
        let mut faces = BTreeSet::new();
        for (row, column, cell, rect) in &cells {
            let Some(layout) = layout::layout_body(&cell.text_body, &cell.paragraphs, rect) else {
                if layout::empty_lines_overflow(&cell.text_body, &cell.paragraphs, rect) {
                    short += 1;
                }
                continue;
            };
            if layout.status == SlideTextFitStatus::Overflow {
                overflowing += 1;
                faces.extend(layout.faces.iter().map(|measured| {
                    if measured.face.eq_ignore_ascii_case(&measured.source_family) {
                        measured.face.clone()
                    } else {
                        format!("{} for {}", measured.face, measured.source_family)
                    }
                }));
            }
            self.svg.push_str(&format!(
                "<g transform=\"translate({} {})\">",
                rect.x, rect.y
            ));
            let cell_prefix = format!("{prefix}-cell-{row}-{column}");
            self.text(&layout, &format!("{cell_prefix}-text"), &cell_prefix);
            self.svg.push_str("</g>");
        }
        self.svg.push_str("</g>");
        if overflowing > 0 {
            // A fit claim names the faces it measured with.
            let measured = if faces.is_empty() {
                String::new()
            } else {
                format!(
                    ", measured in {}",
                    faces.into_iter().collect::<Vec<_>>().join(", ")
                )
            };
            self.warnings.push(format!(
                "'{}' has {overflowing} {} whose text overflows the stored row height{measured}; PowerPoint and LibreOffice grow those rows, and the preview does not",
                shape.name,
                if overflowing == 1 { "cell" } else { "cells" }
            ));
        }
        if short > 0 {
            // Line height does not depend on the face, so no face is named.
            self.warnings.push(format!(
                "'{}' has {short} empty {} too short for a line at {} text size; PowerPoint and LibreOffice grow those rows, and the preview does not",
                shape.name,
                if short == 1 { "cell" } else { "cells" },
                if short == 1 { "its" } else { "their" }
            ));
        }
    }
}

/// Where each of `sizes` starts, laid end to end from 0, then where the
/// last ends.
fn offsets(sizes: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut edges = vec![0.0];
    for size in sizes {
        edges.push(edges[edges.len() - 1] + size);
    }
    edges
}

/// Why an overflowing text box an editor would refit still overflows in
/// the preview, which draws the stored autofit and box.
fn autofit_warning(shape: &SlideShape, status: SlideTextFitStatus) -> Option<String> {
    if status != SlideTextFitStatus::Overflow {
        return None;
    }
    let body = shape.text_body.as_ref()?;
    match body.autofit {
        SlideTextAutofit::ShrinkText => Some(format!(
            "{} shrinks text on overflow, but its text overflows at the stored {}% scale; an editor that refits it draws it smaller than this preview",
            shape.name, body.font_scale
        )),
        SlideTextAutofit::ResizeShape => Some(format!(
            "{} resizes to fit its text, but its text overflows the stored box; an editor that refits it grows the box",
            shape.name
        )),
        SlideTextAutofit::None => None,
    }
}

/// A span's text, in the face and at the size the layout measured it
/// with. The weight is that face's, so fontdb and browsers pick exactly it.
fn span_svg(span: &LineSpan) -> String {
    let (run, face) = (span.run, span.face);
    format!("<tspan font-family=\"'{}'\" font-size=\"{}\" font-weight=\"{}\" font-style=\"{}\" letter-spacing=\"{}\" fill=\"{}\">{}</tspan>", face.family, span.size, face.weight, if run.italic { "italic" } else { "normal" }, run.letter_spacing, xml::escape(&run.color), xml::escape(&span.text))
}
